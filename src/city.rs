use crate::intake::Source;
use axum::body::Bytes;
use reqwest::{Client, Method, StatusCode, Url, header};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use sqlx::PgPool;
use std::{fmt, time::Duration};
use tokio::time::{Instant, sleep, timeout_at};

const JSON_LIMIT: usize = 8 * 1024 * 1024;
const PDF_LIMIT: usize = 16 * 1024 * 1024;
const ATTEMPT_TIMEOUT: Duration = Duration::from_secs(3);
const CALL_TIMEOUT: Duration = Duration::from_secs(8);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ErrorCode {
    BankUnavailable,
    BankTimeout,
    BankNotConnected,
    TokenInvalid,
    RunNotStarted,
    RunFinished,
    RunNotFound,
    KeyReused,
    MessageInCase,
    CaseClosed,
    TransferNotFound,
    AccountNotFound,
    ActionNotFound,
    FreezeNotFound,
    FileNotFound,
    #[serde(other)]
    Other,
}

#[derive(Debug)]
pub enum Error {
    Config,
    UnknownRun,
    InvalidPath,
    Storage,
    Transport,
    TooLarge,
    InvalidResponse,
    RateLimited,
    Rejected { status: u16, code: ErrorCode },
    IntentConflict,
    InProgress,
    Ambiguous,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "City request: {self:?}")
    }
}

impl std::error::Error for Error {}

impl From<sqlx::Error> for Error {
    fn from(_: sqlx::Error) -> Self {
        Self::Storage
    }
}

#[derive(Clone)]
pub struct CityClient {
    pub(crate) pool: PgPool,
    pub(crate) source: Source,
    http: Client,
    origin: Url,
    authorization: header::HeaderValue,
}

#[derive(Clone)]
pub struct CityRun {
    pub(crate) city: CityClient,
    pub(crate) id: i64,
    pub(crate) external: String,
    scope: String,
}

impl CityClient {
    pub(crate) fn new(pool: PgPool, source: Source, key: &str) -> Result<Self, Error> {
        let origin = Url::parse(&source.city_url).map_err(|_| Error::Config)?;
        if !matches!(origin.scheme(), "http" | "https")
            || origin.host().is_none()
            || origin.path() != "/"
            || origin.query().is_some()
            || origin.fragment().is_some()
            || !origin.username().is_empty()
            || origin.password().is_some()
            || key.is_empty()
        {
            return Err(Error::Config);
        }
        let mut authorization =
            header::HeaderValue::from_str(&format!("Bearer {key}")).map_err(|_| Error::Config)?;
        authorization.set_sensitive(true);
        let http = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .no_proxy()
            .connect_timeout(Duration::from_secs(2))
            .build()
            .map_err(|_| Error::Config)?;
        Ok(Self {
            pool,
            source,
            http,
            origin,
            authorization,
        })
    }

    pub async fn run(&self, id: i64) -> Result<CityRun, Error> {
        let external = sqlx::query_scalar(
            "SELECT external_run_id FROM city_runs WHERE id=$1 AND city_url=$2 AND city_instance=$3",
        )
        .bind(id)
        .bind(&self.source.city_url)
        .bind(&self.source.city_instance)
        .fetch_optional(&self.pool)
        .await?
        .ok_or(Error::UnknownRun)?;
        Ok(self.bind_run(id, external))
    }

    pub(crate) fn bind_run(&self, id: i64, external: String) -> CityRun {
        CityRun {
            city: self.clone(),
            id,
            external,
            scope: format!("run:{id}"),
        }
    }

    pub async fn documents(&self, query: &DocumentQuery<'_>) -> Result<Documents, Error> {
        let mut url = self.url(["documents"])?;
        query.apply(&mut url);
        self.get(&self.document_scope(), url).await
    }

    pub async fn document_file(&self, id: &str) -> Result<Vec<u8>, Error> {
        self.download(&self.document_scope(), self.url(["documents", id, "file"])?)
            .await
    }

    fn document_scope(&self) -> String {
        format!(
            "documents:{}:{}",
            self.origin.origin().ascii_serialization(),
            self.source.city_instance
        )
    }

    fn url<'a>(&self, path: impl IntoIterator<Item = &'a str>) -> Result<Url, Error> {
        let mut url = self.origin.clone();
        let mut segments = url.path_segments_mut().map_err(|_| Error::Config)?;
        segments.clear().push("v1");
        for part in path {
            if matches!(part, "" | "." | "..") || part.len() > 512 {
                return Err(Error::InvalidPath);
            }
            segments.push(part);
        }
        drop(segments);
        Ok(url)
    }

    async fn get<T: DeserializeOwned>(&self, scope: &str, url: Url) -> Result<T, Error> {
        let bytes = self.request(scope, url, None, JSON_LIMIT).await?;
        serde_json::from_slice(&bytes).map_err(|_| Error::InvalidResponse)
    }

    async fn download(&self, scope: &str, url: Url) -> Result<Vec<u8>, Error> {
        self.request(scope, url, None, PDF_LIMIT).await
    }

    async fn request(
        &self,
        scope: &str,
        url: Url,
        write: Option<(&str, &Bytes)>,
        limit: usize,
    ) -> Result<Vec<u8>, Error> {
        let deadline = Instant::now() + CALL_TIMEOUT;
        for attempt in 0..3 {
            timeout_at(deadline, self.reserve_request(scope))
                .await
                .map_err(|_| Error::RateLimited)??;
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(Error::RateLimited);
            }
            let method = if write.is_some() {
                Method::POST
            } else {
                Method::GET
            };
            let mut request = self
                .http
                .request(method, url.clone())
                .header(header::AUTHORIZATION, self.authorization.clone())
                .timeout(ATTEMPT_TIMEOUT.min(remaining));
            if let Some((key, body)) = write {
                request = request
                    .header("Idempotency-Key", key)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(body.clone());
            }
            let response = request.send().await.map_err(|_| Error::Transport)?;
            let status = response.status();
            if status == StatusCode::TOO_MANY_REQUESTS {
                let retry_after = response
                    .headers()
                    .get(header::RETRY_AFTER)
                    .and_then(|value| value.to_str().ok())
                    .and_then(|value| value.parse::<u64>().ok())
                    .map(Duration::from_secs)
                    .unwrap_or_default();
                let backoff = Duration::from_millis(100 << attempt).max(retry_after);
                if attempt == 2 || backoff >= deadline.saturating_duration_since(Instant::now()) {
                    return Err(Error::RateLimited);
                }
                sleep(backoff).await;
                continue;
            }
            if status.is_success() {
                return bounded_body(response, limit).await;
            }
            #[derive(Deserialize)]
            struct Rejection {
                error: ErrorCode,
            }
            let code = bounded_body(response, 16 * 1024)
                .await
                .ok()
                .and_then(|body| serde_json::from_slice::<Rejection>(&body).ok())
                .map_or(ErrorCode::Other, |error| error.error);
            return Err(Error::Rejected {
                status: status.as_u16(),
                code,
            });
        }
        Err(Error::RateLimited)
    }

    async fn reserve_request(&self, scope: &str) -> Result<(), Error> {
        sqlx::query("INSERT INTO city_rate_limits (scope) VALUES ($1) ON CONFLICT DO NOTHING")
            .bind(scope)
            .execute(&self.pool)
            .await?;
        loop {
            // Sample after locking so waiters at the window boundary see the latest grants.
            let wait_ms: i64 = sqlx::query_scalar(
                "WITH locked AS MATERIALIZED (
                    SELECT recent FROM city_rate_limits WHERE scope=$1 FOR UPDATE
                 ), stamp AS MATERIALIZED (
                    SELECT clock_timestamp() AS at, recent FROM locked
                 ), active AS MATERIALIZED (
                    SELECT at, ARRAY(SELECT t FROM unnest(recent) AS r(t)
                        WHERE t > at - interval '1010 milliseconds' ORDER BY t) AS kept FROM stamp
                 )
                 UPDATE city_rate_limits SET recent=CASE WHEN cardinality(kept)<10
                    THEN array_append(kept, at) ELSE kept END FROM active WHERE scope=$1
                 RETURNING CASE WHEN cardinality(kept)<10 THEN 0::bigint ELSE
                    GREATEST(1, ceil(extract(epoch FROM (kept[1] + interval '1010 milliseconds' - at))*1000)::bigint) END",
            ).bind(scope).fetch_one(&self.pool).await?;
            if wait_ms == 0 {
                return Ok(());
            }
            sleep(Duration::from_millis(wait_ms as u64)).await;
        }
    }
}

async fn bounded_body(mut response: reqwest::Response, limit: usize) -> Result<Vec<u8>, Error> {
    if response
        .content_length()
        .is_some_and(|length| length > limit as u64)
    {
        return Err(Error::TooLarge);
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| Error::Transport)? {
        if chunk.len() > limit - bytes.len() {
            return Err(Error::TooLarge);
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

#[derive(Clone, Copy)]
enum Recovery<'a> {
    Manual,
    SameKey,
    Join(&'a str),
}

#[derive(Serialize, Deserialize)]
enum Receipt<T> {
    Accepted(T),
    Rejected { status: u16, code: ErrorCode },
}

impl<T> Receipt<T> {
    fn into_result(self) -> Result<T, Error> {
        match self {
            Self::Accepted(result) => Ok(result),
            Self::Rejected { status, code } => Err(Error::Rejected { status, code }),
        }
    }
}

enum WriteOutcome<T> {
    Finished(Receipt<T>),
    Retry(Error),
    Uncertain,
}

fn classify_write<T>(response: Result<T, Error>) -> WriteOutcome<T> {
    match response {
        Ok(result) => WriteOutcome::Finished(Receipt::Accepted(result)),
        Err(
            error @ (Error::RateLimited
            | Error::Storage
            | Error::Rejected {
                status: 503,
                code: ErrorCode::BankUnavailable,
            }
            | Error::Rejected {
                status: 409,
                code: ErrorCode::RunNotStarted,
            }
            | Error::Rejected {
                status: 403,
                code: ErrorCode::BankNotConnected,
            }
            | Error::Rejected { status: 401, .. }),
        ) => WriteOutcome::Retry(error),
        Err(Error::Rejected { status, code }) if (400..500).contains(&status) => {
            WriteOutcome::Finished(Receipt::Rejected { status, code })
        }
        // The bank may have received this; only a reconcilable operation can resume.
        Err(_) => WriteOutcome::Uncertain,
    }
}

impl CityRun {
    pub fn internal_id(&self) -> i64 {
        self.id
    }
    pub fn external_id(&self) -> &str {
        &self.external
    }

    fn url(&self, path: &[&str]) -> Result<Url, Error> {
        self.city.url(
            ["runs", self.external.as_str()]
                .into_iter()
                .chain(path.iter().copied()),
        )
    }

    async fn get<T: DeserializeOwned>(&self, path: &[&str]) -> Result<T, Error> {
        self.city.get(&self.scope, self.url(path)?).await
    }

    pub async fn account(&self, account: &str) -> Result<Account, Error> {
        self.get(&["accounts", account]).await
    }

    pub async fn account_transfers(
        &self,
        account: &str,
        from: Option<&str>,
        to: Option<&str>,
    ) -> Result<AccountTransfers, Error> {
        let mut url = self.url(&["accounts", account, "transfers"])?;
        if from.is_some() || to.is_some() {
            let mut query = url.query_pairs_mut();
            if let Some(from) = from {
                query.append_pair("from", from);
            }
            if let Some(to) = to {
                query.append_pair("to", to);
            }
        }
        self.city.get(&self.scope, url).await
    }

    pub async fn transfer(&self, reference: &str) -> Result<Transfer, Error> {
        self.get(&["transfers", reference]).await
    }

    pub async fn run_state(&self) -> Result<RunState, Error> {
        self.get(&[]).await
    }

    pub async fn action_state(&self, action: &str) -> Result<ActionState, Error> {
        self.get(&["actions", action]).await
    }

    pub async fn freeze(&self, freeze: &str) -> Result<Freeze, Error> {
        self.get(&["freezes", freeze]).await
    }

    pub async fn documents(&self, query: &DocumentQuery<'_>) -> Result<Documents, Error> {
        let mut url = self.url(&["documents"])?;
        query.apply(&mut url);
        self.city.get(&self.scope, url).await
    }

    pub async fn file(&self, file: &str) -> Result<Vec<u8>, Error> {
        self.city
            .download(&self.scope, self.url(&["files", file])?)
            .await
    }

    /// Only the documented base or same-run file path can carry the City bearer key.
    pub(crate) async fn rule_attachment(&self, id: &str, supplied: &str) -> Result<Vec<u8>, Error> {
        let url = self.rule_attachment_url(id, supplied)?;
        self.city.download(&self.scope, url).await
    }

    fn rule_attachment_url(&self, id: &str, supplied: &str) -> Result<Url, Error> {
        let base = self.city.url(["documents", id, "file"])?;
        let local = self.url(&["files", id])?;
        [base, local]
            .into_iter()
            .find(|url| url.path() == supplied)
            .ok_or(Error::InvalidPath)
    }

    pub async fn inbox(&self, after: i64) -> Result<Vec<Value>, Error> {
        #[derive(Deserialize)]
        struct Inbox {
            events: Vec<Value>,
        }
        let mut url = self.url(&["inbox"])?;
        url.query_pairs_mut()
            .append_pair("after", &after.to_string());
        self.city
            .get::<Inbox>(&self.scope, url)
            .await
            .map(|inbox| inbox.events)
    }

    pub async fn action(
        &self,
        intent: &str,
        case: &str,
        request: &ActionRequest<'_>,
    ) -> Result<NewAction, Error> {
        self.write(
            intent,
            &["cases", case, "actions"],
            request,
            Recovery::SameKey,
        )
        .await
    }

    pub async fn open_case(&self, intent: &str, message_ids: &[&str]) -> Result<CaseId, Error> {
        self.write(
            intent,
            &["cases"],
            &json!({"message_ids": message_ids}),
            Recovery::Manual,
        )
        .await
    }

    pub async fn add_message(
        &self,
        intent: &str,
        case: &str,
        message: &str,
    ) -> Result<CaseId, Error> {
        self.write(
            intent,
            &["cases", case, "messages"],
            &json!({"message_id": message}),
            Recovery::Manual,
        )
        .await
    }

    pub async fn reply(&self, intent: &str, message: &str, text: &str) -> Result<MessageId, Error> {
        self.write(
            intent,
            &["messages", message, "reply"],
            &json!({"message": text}),
            Recovery::Manual,
        )
        .await
    }

    pub async fn close_case(
        &self,
        intent: &str,
        case: &str,
        request: &CloseCase<'_>,
    ) -> Result<Closed, Error> {
        self.write(intent, &["cases", case, "close"], request, Recovery::Manual)
            .await
    }

    pub(crate) async fn connect_bank(
        &self,
        intent: &str,
        bank: &str,
        token: &str,
    ) -> Result<(), Error> {
        self.write::<Connected>(
            intent,
            &["banks", bank, "connect"],
            &json!({"token": token}),
            Recovery::Join(bank),
        )
        .await
        .map(|_| ())
    }

    async fn write<T: Serialize + DeserializeOwned>(
        &self,
        intent: &str,
        path: &[&str],
        body: &impl Serialize,
        recovery: Recovery<'_>,
    ) -> Result<T, Error> {
        // Reserving this namespace keeps a decision operation from shadowing a join job.
        if intent.is_empty()
            || intent.len() > 256
            || intent.starts_with("bank-join:") != matches!(recovery, Recovery::Join(_))
        {
            return Err(Error::IntentConflict);
        }
        let url = self.url(path)?;
        let body = Bytes::from(serde_json::to_vec(body).map_err(|_| Error::InvalidResponse)?);
        if body.len() > 1024 * 1024 {
            return Err(Error::TooLarge);
        }
        let pool = &self.city.pool;
        sqlx::query(
            "INSERT INTO city_writes (run_id,intent,target,digest)
             VALUES ($1,$2,$3,sha256($4)) ON CONFLICT (run_id,intent) DO NOTHING",
        )
        .bind(self.id)
        .bind(intent)
        .bind(url.path())
        .bind(body.as_ref())
        .execute(pool)
        .await?;
        let (same, state, receipt): (bool, String, Option<Value>) = sqlx::query_as(
            "SELECT target=$3 AND digest=sha256($4), state, receipt
             FROM city_writes WHERE run_id=$1 AND intent=$2",
        )
        .bind(self.id)
        .bind(intent)
        .bind(url.path())
        .bind(body.as_ref())
        .fetch_one(pool)
        .await?;
        if !same {
            return Err(Error::IntentConflict);
        }
        if let Some(receipt) = receipt {
            return serde_json::from_value::<Receipt<T>>(receipt)
                .map_err(|_| Error::Storage)?
                .into_result();
        }
        let resumable = !matches!(recovery, Recovery::Manual);
        let claim: Option<(String, i32)> = sqlx::query_as(
            "UPDATE city_writes SET state='sending', attempts=attempts+1,
               retry_at=clock_timestamp()+interval '15 seconds'
             WHERE run_id=$1 AND intent=$2 AND retry_at<=clock_timestamp()
               AND (state='ready' OR ($3 AND state IN ('sending','uncertain')))
             RETURNING key::text, attempts",
        )
        .bind(self.id)
        .bind(intent)
        .bind(resumable)
        .fetch_optional(pool)
        .await?;
        let Some((key, attempt)) = claim else {
            if !resumable && matches!(state.as_str(), "sending" | "uncertain") {
                return Err(Error::Ambiguous);
            }
            return Err(Error::InProgress);
        };
        let response = self
            .city
            .request(&self.scope, url, Some((&key, &body)), JSON_LIMIT)
            .await
            .and_then(|bytes| {
                if let Recovery::Join(bank) = recovery {
                    let ack: Connected =
                        serde_json::from_slice(&bytes).map_err(|_| Error::InvalidResponse)?;
                    if !ack.connected || ack.bank != bank {
                        return Err(Error::InvalidResponse);
                    }
                }
                serde_json::from_slice::<T>(&bytes).map_err(|_| Error::InvalidResponse)
            });
        let outcome = classify_write(response);
        let (state, delay, stored) = match &outcome {
            WriteOutcome::Finished(receipt) => (
                "finished",
                0,
                Some(serde_json::to_value(receipt).map_err(|_| Error::Storage)?),
            ),
            WriteOutcome::Retry(_) => ("ready", backoff(attempt), None),
            WriteOutcome::Uncertain => (
                "uncertain",
                if matches!(recovery, Recovery::Join(_)) {
                    backoff(attempt)
                } else {
                    0
                },
                None,
            ),
        };
        let saved = sqlx::query(
            "UPDATE city_writes SET state=$4, retry_at=clock_timestamp()+$5*interval '1 second', receipt=$6
             WHERE run_id=$1 AND intent=$2 AND attempts=$3",
        ).bind(self.id).bind(intent).bind(attempt).bind(state).bind(delay).bind(stored).execute(pool).await
            .map_err(|_| Error::Ambiguous)?;
        if saved.rows_affected() != 1 {
            return Err(Error::Ambiguous);
        }
        match outcome {
            WriteOutcome::Finished(receipt) => receipt.into_result(),
            WriteOutcome::Retry(error) => Err(error),
            WriteOutcome::Uncertain => Err(Error::Ambiguous),
        }
    }
}

fn backoff(attempt: i32) -> i32 {
    (1 << (attempt - 1).min(5)).min(30)
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ActionRequest<'a> {
    WatchAccount {
        account_id: &'a str,
        minutes: u8,
    },
    AskCaller {
        info: CallerInfo,
        #[serde(skip_serializing_if = "Option::is_none")]
        message_id: Option<&'a str>,
    },
    SendCode {
        account_id: &'a str,
    },
    RequestFreeze {
        account_id: &'a str,
        amount: i64,
        basis: &'a str,
        evidence: &'a [&'a str],
        #[serde(skip_serializing_if = "Option::is_none")]
        channel: Option<FreezeChannel>,
    },
    ConfirmFreeze {
        freeze_id: &'a str,
        basis: &'a str,
        evidence: &'a [&'a str],
    },
    ReleaseFreeze {
        freeze_id: &'a str,
        reason: &'a str,
        evidence: &'a [&'a str],
    },
    Escalate {
        account_id: &'a str,
        amount: i64,
        evidence: &'a [&'a str],
    },
    ListRequests,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum CallerInfo {
    TransactionId,
    AmountAndTime,
    Recipient,
    PaymentProof,
    OneTimeCode,
    RecentActivity,
    PoliceReport,
    HowItHappened,
    SourceOfMoney,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum FreezeChannel {
    Night,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Outcome {
    Recovered,
    Partial,
    Lost,
    Rejected,
    Duplicate,
    Released,
    ReleaseRefused,
}

#[derive(Serialize)]
pub struct CloseCase<'a> {
    pub outcome: Outcome,
    pub message_to_caller: &'a str,
    pub report_to_bank: &'a str,
    pub evidence: &'a [&'a str],
}

#[derive(Deserialize, Serialize)]
pub struct NewAction {
    pub action_id: String,
    pub ready_at: String,
}
#[derive(Deserialize, Serialize)]
pub struct CaseId {
    pub case_id: String,
}
#[derive(Deserialize, Serialize)]
pub struct MessageId {
    pub message_id: String,
}
#[derive(Deserialize, Serialize)]
pub struct Closed {
    pub case_id: String,
    pub outcome: Outcome,
}
#[derive(Deserialize, Serialize)]
struct Connected {
    bank: String,
    connected: bool,
}

#[derive(Deserialize, Serialize)]
pub struct Transfer {
    #[serde(rename = "ref")]
    pub reference: String,
    pub at: String,
    pub amount: i64,
    pub memo: String,
    pub from_account: String,
    pub from_bank: String,
    pub to_account: String,
    pub to_bank: String,
}

#[derive(Deserialize, Serialize)]
pub struct AccountTransfers {
    pub account_id: String,
    pub transfers: Vec<AccountTransfer>,
}

#[derive(Deserialize, Serialize)]
pub struct AccountTransfer {
    #[serde(rename = "ref")]
    pub reference: String,
    pub at: String,
    pub dir: Direction,
    pub amount: i64,
    pub other_bank: String,
    pub other: Option<String>,
    pub memo: Option<String>,
    pub dealt_before: Option<bool>,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Direction {
    In,
    Out,
}

#[derive(Deserialize, Serialize)]
pub struct Account {
    pub account_id: String,
    pub bank: String,
    #[serde(rename = "type")]
    pub account_type: String,
    pub opened: String,
    pub monthly: Vec<Month>,
    #[serde(flatten)]
    pub view: AccountView,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "view", rename_all = "SCREAMING_SNAKE_CASE")]
pub enum AccountView {
    Full {
        customer_id: String,
        owner: String,
        phone: String,
        sim_changed: Option<String>,
        balance: i64,
        freezes: Vec<Freeze>,
    },
    Limited {
        own_freezes: Vec<Freeze>,
    },
}

#[derive(Deserialize, Serialize)]
pub struct Month {
    pub month: String,
    #[serde(rename = "in")]
    pub incoming: i64,
    pub out: i64,
    pub count: i64,
}

#[derive(Deserialize, Serialize)]
pub struct Freeze {
    pub freeze_id: String,
    pub account_id: String,
    pub amount: i64,
    pub kind: String,
    pub basis: Option<String>,
    pub status: String,
}

#[derive(Deserialize, Serialize)]
pub struct RunState {
    pub run_id: String,
    pub status: RunStatus,
    pub at: String,
    pub ends_at: Option<String>,
    pub messages: Vec<String>,
    pub cases: Vec<CaseState>,
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum RunStatus {
    Joining,
    Running,
    Ended,
}

#[derive(Deserialize, Serialize)]
pub struct CaseState {
    pub case_id: String,
    pub opened_at: String,
    #[serde(deserialize_with = "present_option")]
    pub closed_at: Option<String>,
    #[serde(deserialize_with = "present_option")]
    pub outcome: Option<Outcome>,
    pub message_ids: Vec<String>,
    pub action_ids: Vec<String>,
    pub freeze_ids: Vec<String>,
}

fn present_option<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer)
}

#[derive(Deserialize, Serialize)]
pub struct ActionState {
    pub action_id: String,
    pub case_id: String,
    #[serde(rename = "type")]
    pub action_type: String,
    pub started_at: String,
    pub ready_at: String,
    pub result: Option<Value>,
}

#[derive(Default)]
pub struct DocumentQuery<'a> {
    pub limit: Option<u8>,
    pub offset: Option<u64>,
    pub issuer: Option<&'a str>,
    pub format: Option<DocumentFormat>,
}

impl DocumentQuery<'_> {
    fn apply(&self, url: &mut Url) {
        if self.limit.is_none()
            && self.offset.is_none()
            && self.issuer.is_none()
            && self.format.is_none()
        {
            return;
        }
        let mut pairs = url.query_pairs_mut();
        if let Some(limit) = self.limit {
            pairs.append_pair("limit", &limit.to_string());
        }
        if let Some(offset) = self.offset {
            pairs.append_pair("offset", &offset.to_string());
        }
        if let Some(issuer) = self.issuer {
            pairs.append_pair("issuer", issuer);
        }
        if let Some(format) = self.format {
            pairs.append_pair(
                "format",
                match format {
                    DocumentFormat::Pdf => "PDF",
                    DocumentFormat::Text => "TEXT",
                },
            );
        }
    }
}

#[derive(Clone, Copy)]
pub enum DocumentFormat {
    Pdf,
    Text,
}

#[derive(Deserialize, Serialize)]
pub struct Documents {
    pub documents: Vec<Document>,
    pub total: u64,
    pub limit: u64,
    pub offset: u64,
    pub next: Option<String>,
}

#[derive(Deserialize, Serialize)]
pub struct Document {
    pub id: String,
    pub issuer: String,
    pub title: String,
    pub issued: String,
    pub effective: String,
    pub replaces: Option<String>,
    pub body: Option<String>,
    pub attachment: Option<Attachment>,
    pub withdrawn_at: Option<String>,
}

#[derive(Deserialize, Serialize)]
pub struct Attachment {
    pub id: String,
    pub name: String,
    pub content_type: String,
    pub url: String,
}

#[cfg(test)]
mod tests {
    use super::CaseState;
    use serde_json::json;

    #[test]
    fn case_state_requires_closed_at_and_outcome_keys() {
        let open: CaseState = serde_json::from_value(json!({
            "case_id": "c-1",
            "opened_at": "2040-05-01T10:00:00Z",
            "closed_at": null,
            "outcome": null,
            "message_ids": ["m-1"],
            "action_ids": [],
            "freeze_ids": []
        }))
        .expect("explicit nulls must deserialize");
        assert!(open.closed_at.is_none());
        assert!(open.outcome.is_none());

        let missing_closed_at = serde_json::from_value::<CaseState>(json!({
            "case_id": "c-1",
            "opened_at": "2040-05-01T10:00:00Z",
            "outcome": null,
            "message_ids": ["m-1"],
            "action_ids": [],
            "freeze_ids": []
        }));
        assert!(missing_closed_at.is_err());

        let missing_outcome = serde_json::from_value::<CaseState>(json!({
            "case_id": "c-1",
            "opened_at": "2040-05-01T10:00:00Z",
            "closed_at": null,
            "message_ids": ["m-1"],
            "action_ids": [],
            "freeze_ids": []
        }));
        assert!(missing_outcome.is_err());
    }
}
