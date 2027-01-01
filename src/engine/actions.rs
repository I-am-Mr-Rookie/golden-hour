use super::{Case, Engine, string};
use crate::{
    city::{ActionRequest, CallerInfo, CityRun, Error, ErrorCode, FreezeChannel},
    runtime::Clock,
};
use serde_json::{Value, json};
use sqlx::FromRow;

#[derive(FromRow)]
struct Action {
    id: i64,
    case_id: String,
    bank: String,
    request: Value,
    city_action: Option<String>,
    case_state: Value,
}

pub(super) async fn queue(
    run: &CityRun,
    case: &Case,
    bank: &str,
    purpose: &str,
    request: Value,
) -> Result<(), Error> {
    sqlx::query("INSERT INTO engine_actions (case_id,purpose,bank,request) VALUES ($1,$2,$3,$4) ON CONFLICT DO NOTHING")
        .bind(&case.id).bind(purpose).bind(bank).bind(request).execute(&run.city.pool).await?;
    Ok(())
}

pub(super) async fn case_for_action(
    run: &CityRun,
    id: &str,
) -> Result<Option<(Case, Value)>, Error> {
    let row: Option<(Value, Value)> = sqlx::query_as("SELECT c.state,a.request FROM engine_cases c JOIN engine_actions a ON a.case_id=c.id WHERE c.run_id=$1 AND a.city_action=$2")
        .bind(run.id).bind(id).fetch_optional(&run.city.pool).await?;
    row.map(|(state, request)| Ok((Case::decode(state)?, request)))
        .transpose()
}

impl Engine {
    pub(super) async fn dispatch(&self, run: &CityRun, clock: &Clock) -> Result<(), Error> {
        let actions: Vec<Action> = sqlx::query_as(
            "SELECT a.id,a.case_id,a.bank,a.request,a.city_action,c.state AS case_state FROM engine_actions a
             JOIN engine_cases c ON c.id=a.case_id WHERE c.run_id=$1 AND a.state IN ('queued','pending')
             AND a.retry_at<=clock_timestamp() AND (a.ready_city IS NULL OR a.ready_city::timestamptz <= $2::timestamptz)
             ORDER BY CASE WHEN a.city_action IS NULL AND a.request->>'type' IN ('CONFIRM_FREEZE','RELEASE_FREEZE') THEN 0
                 WHEN a.city_action IS NULL AND a.request->>'type'='REQUEST_FREEZE' THEN 1 ELSE 2 END, a.id LIMIT 12",
        ).bind(run.id).bind(clock.at.to_rfc3339()).fetch_all(&run.city.pool).await?;
        for mut action in actions {
            if clock.closing() {
                break;
            }
            let (case_state, dirty): (Value, bool) =
                sqlx::query_as("SELECT state,dirty FROM engine_cases WHERE id=$1")
                    .bind(&action.case_id)
                    .fetch_one(&run.city.pool)
                    .await?;
            action.case_state = case_state;
            if let Some(id) = &action.city_action {
                if let Ok(state) = run.action_state(id).await
                    && state.action_id == *id
                    && let Some(result) = state.result
                {
                    let start = crate::runtime::parse_time(&state.started_at)?
                        .min(clock.at)
                        .to_rfc3339();
                    self.apply_result(run, action, &clock.at.to_rfc3339(), Some(&start), &result)
                        .await?;
                } else {
                    defer(run, action.id, 2).await?;
                }
                continue;
            }
            let intent = format!("engine-action:{}", action.id);
            let mut case = Case::decode(action.case_state.clone())?;
            let request = &action.request;
            let evidence: Vec<&str> = request["evidence"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            let Ok(payload) = to_city(request, &evidence) else {
                self.abort_action(
                    run,
                    &action,
                    &mut case,
                    clock,
                    "The queued request is invalid.",
                )
                .await?;
                continue;
            };
            let kind = string(request, "type")?;
            if dirty && request.get("assessment").is_some() {
                continue;
            }
            let state: Option<String> =
                sqlx::query_scalar("SELECT state FROM city_writes WHERE run_id=$1 AND intent=$2")
                    .bind(run.id)
                    .bind(&intent)
                    .fetch_optional(&run.city.pool)
                    .await?;
            let fresh = state.as_deref().is_none_or(|state| state == "ready");
            if fresh
                && case.closed
                && !(kind == "CONFIRM_FREEZE"
                    || kind == "RELEASE_FREEZE" && request.get("assessment").is_some())
            {
                self.abort_action(
                    run,
                    &action,
                    &mut case,
                    clock,
                    "No time remains for this request.",
                )
                .await?;
                continue;
            }
            if state.as_deref() != Some("finished")
                && matches!(kind, "REQUEST_FREEZE" | "CONFIRM_FREEZE" | "RELEASE_FREEZE")
            {
                match self
                    .authorize_dispatch(run, &case, &action.bank, request, action.id, clock)
                    .await
                {
                    Ok(true) => (),
                    Ok(false) => {
                        if fresh {
                            self.abort_action(
                                run,
                                &action,
                                &mut case,
                                clock,
                                "The current balance or bank rule no longer permits this request.",
                            )
                            .await?;
                        } else {
                            defer(run, action.id, 3).await?;
                        }
                        continue;
                    }
                    Err(Error::Storage) => return Err(Error::Storage),
                    Err(_) => {
                        defer(run, action.id, 2).await?;
                        continue;
                    }
                }
            }
            if clock.ended_before_write(run).await? || clock.closing() {
                break;
            }
            let key = format!("action:{}:sent", action.id);
            let at = clock.at.to_rfc3339();
            if matches!(
                kind,
                "REQUEST_FREEZE" | "CONFIRM_FREEZE" | "RELEASE_FREEZE" | "ESCALATE"
            ) && state.as_deref() != Some("finished")
                && sqlx::query_scalar::<_, bool>("SELECT city_money_blocked($1,$2)")
                    .bind(run.id)
                    .bind(&action.bank)
                    .fetch_one(&run.city.pool)
                    .await?
            {
                defer(run, action.id, 3).await?;
                continue;
            }
            match run.action(&intent, &case.city_case, &payload).await {
                Ok(ack) => {
                    crate::runtime::parse_time(&ack.ready_at)?;
                    let mut tx = run.city.pool.begin().await?;
                    sqlx::query("UPDATE engine_actions SET state='pending',city_action=$2,ready_city=$3 WHERE id=$1")
                        .bind(action.id).bind(&ack.action_id).bind(&ack.ready_at).execute(&mut *tx).await?;
                    case.step(
                        &key,
                        &at,
                        &action.bank,
                        kind,
                        "City accepted the request for processing",
                        "PENDING",
                        "An acknowledgment is not a decision from the bank.",
                        None,
                    );
                    action_citations(&mut case, &key, request);
                    if let ActionRequest::AskCaller { info, .. } = payload {
                        let question = match info {
                            CallerInfo::TransactionId => "Can you share the transfer reference?",
                            CallerInfo::AmountAndTime => {
                                "What was the amount and time of the transfer?"
                            }
                            CallerInfo::Recipient => "Who received the transfer?",
                            CallerInfo::SourceOfMoney => "Where did the money come from?",
                            CallerInfo::HowItHappened => "Can you describe what happened?",
                            CallerInfo::PaymentProof => "Can you share proof of the payment?",
                            CallerInfo::PoliceReport => "Can you share the police report?",
                            CallerInfo::OneTimeCode => "Please provide the one-time code.",
                            CallerInfo::RecentActivity => {
                                "Can you describe recent activity on your account?"
                            }
                        };
                        case.talk(&at, &action.bank, "US", question, &[]);
                    }
                    if let Some(step) = case.record["steps"]
                        .as_array_mut()
                        .and_then(|steps| steps.iter_mut().find(|step| step["key"] == key))
                    {
                        step["ready_at"] = json!(ack.ready_at);
                    }
                    case.store(run.id, dirty, &mut tx).await?;
                    tx.commit().await?;
                }
                Err(Error::Rejected { status, code })
                    if (400..500).contains(&status)
                        && !matches!(status, 401 | 429)
                        && !matches!(
                            code,
                            ErrorCode::RunNotStarted | ErrorCode::BankNotConnected
                        ) =>
                {
                    let mut tx = run.city.pool.begin().await?;
                    sqlx::query("UPDATE engine_actions SET state='done' WHERE id=$1")
                        .bind(action.id)
                        .execute(&mut *tx)
                        .await?;
                    case.step(
                        &key,
                        &at,
                        &action.bank,
                        kind,
                        "City declined the request",
                        "REJECTED",
                        "The request did not take effect.",
                        None,
                    );
                    action_citations(&mut case, &key, request);
                    case.store(run.id, dirty, &mut tx).await?;
                    tx.commit().await?;
                }
                Err(Error::Storage) => return Err(Error::Storage),
                Err(error) => {
                    let delay = if matches!(error, Error::Ambiguous) {
                        2
                    } else {
                        1
                    };
                    defer(run, action.id, delay).await?;
                    if !matches!(error, Error::InProgress) {
                        case.step(
                            &format!("action:{}:retry", action.id),
                            &at,
                            &action.bank,
                            kind,
                            "Bank did not finish the request",
                            "RETRYING",
                            "The worker will reuse the original request identity.",
                            None,
                        );
                        case.save(run, dirty).await?;
                    }
                }
            }
        }
        Ok(())
    }

    async fn abort_action(
        &self,
        run: &CityRun,
        action: &Action,
        case: &mut Case,
        clock: &Clock,
        reason: &str,
    ) -> Result<(), Error> {
        let mut tx = run.city.pool.begin().await?;
        sqlx::query("UPDATE engine_actions SET state='done' WHERE id=$1")
            .bind(action.id)
            .execute(&mut *tx)
            .await?;
        case.step(
            &format!("action:{}:held", action.id),
            &clock.at.to_rfc3339(),
            &action.bank,
            action.request["type"].as_str().unwrap_or("ACTION"),
            "The guard withheld the request",
            "HELD",
            reason,
            None,
        );
        case.store(run.id, true, &mut tx).await?;
        tx.commit().await?;
        Ok(())
    }

    pub(super) async fn action_event(
        &self,
        run: &CityRun,
        n: i64,
        event: &Value,
    ) -> Result<(), Error> {
        let id = string(event, "action_id")?;
        let row = sqlx::query_as::<_, Action>(
            "SELECT a.id,a.case_id,a.bank,a.request,a.city_action,c.state AS case_state FROM engine_actions a
             JOIN engine_cases c ON c.id=a.case_id WHERE c.run_id=$1 AND a.city_action=$2 AND a.state='pending'",
        ).bind(run.id).bind(id).fetch_optional(&run.city.pool).await?;
        let action = match row {
            Some(action) => Some(action),
            None => reconcile_action_result(run, n, id, event).await?,
        };
        if let Some(action) = action {
            let at = string(event, "at")?;
            self.apply_result(run, action, at, None, &event["result"])
                .await?;
        }
        Ok(())
    }

    async fn apply_result(
        &self,
        run: &CityRun,
        action: Action,
        at: &str,
        poll_started_at: Option<&str>,
        result: &Value,
    ) -> Result<(), Error> {
        let mut case = Case::decode(action.case_state)?;
        let kind = string(&action.request, "type")?;
        let status = result["status"].as_str().unwrap_or_default();
        let mut result_label = "RECEIVED";
        let dirty = true;
        match kind {
            "ASK_CALLER" => {
                if status == "AVAILABLE" {
                    let message = action.request["message_id"]
                        .as_str()
                        .unwrap_or(&case.message)
                        .to_owned();
                    case.caller_evidence(&message, string(&action.request, "info")?, at, result);
                }
                result_label = match status {
                    "AVAILABLE" => "AVAILABLE",
                    "LATER" => "LATER",
                    _ => "MISSING",
                };
            }
            "REQUEST_FREEZE" if status == "ACCEPTED" => {
                let freeze = string(result, "freeze_id")?;
                let actual_kind = match result["kind"].as_str() {
                    Some("PERMANENT") => "PERMANENT",
                    Some("TEMPORARY") => "TEMPORARY",
                    _ => "UNKNOWN",
                };
                // A case may learn the freeze ID only after the withdrawal event was applied.
                let review: bool = sqlx::query_scalar(
                    "SELECT EXISTS(SELECT 1 FROM city_events e JOIN city_runs r ON r.id=e.run_id
                     WHERE e.run_id=$1 AND e.kind='RULE_CHANGE' AND e.n<=r.replay_cursor
                       AND e.payload->>'bank'=$2 AND e.payload->>'withdrawn'=$3
                       AND e.payload->'freezes_under_review' ? $4)",
                )
                .bind(run.id)
                .bind(&action.bank)
                .bind(action.request["basis"].as_str())
                .bind(freeze)
                .fetch_one(&run.city.pool)
                .await?;
                let freeze_status = if review { "UNDER_REVIEW" } else { "ACTIVE" };
                let freezes = case.record["freezes"]
                    .as_array_mut()
                    .expect("case projection shape");
                let stamped = result["accepted_at"]
                    .as_str()
                    .and_then(|value| crate::runtime::parse_time(value).ok());
                let accepted = stamped.map_or_else(
                    || poll_started_at.unwrap_or(at).to_owned(),
                    |value| value.to_rfc3339(),
                );
                let expiry = result["expires_at"]
                    .as_str()
                    .or_else(|| result["ends_at"].as_str())
                    .and_then(|value| crate::runtime::parse_time(value).ok())
                    .map(|value| value.to_rfc3339());
                if let Some(row) = freezes.iter_mut().find(|row| row["id"] == freeze) {
                    if row["status"] == "ACTIVE" && row["expires_at"].is_null() {
                        row["expires_at"] = json!(expiry);
                    }
                    if review
                        && row["status"] == "ACTIVE"
                        && row["basis"] == action.request["basis"]
                    {
                        row["status"] = json!(freeze_status);
                    }
                } else {
                    freezes.push(json!({"id":freeze,"account":action.request["account_id"],"bank":action.bank,
                        "amount":action.request["amount"],"basis":action.request["basis"],"kind":actual_kind,
                        "status":freeze_status,"at":accepted,"expires_at":expiry,"rule_minutes":action.request["rule_minutes"],
                        "observed_seconds":action.request["observed_seconds"],
                        "accepted_time_verified":stamped.is_some() || poll_started_at.is_none()}));
                }
                if actual_kind == "TEMPORARY" {
                    case.next_hold_review = Some(at.to_owned());
                }
                case.update_frozen();
                result_label = "ACCEPTED";
            }
            "CONFIRM_FREEZE" if status == "ACCEPTED" => {
                let freeze = string(&action.request, "freeze_id")?;
                if let Some(row) = case.record["freezes"]
                    .as_array_mut()
                    .and_then(|rows| rows.iter_mut().find(|row| row["id"] == freeze))
                {
                    row["kind"] = json!("PERMANENT");
                    row["basis"] = action.request["basis"].clone();
                }
                case.mark_freeze(freeze, "ACTIVE");
                result_label = "ACCEPTED";
            }
            "RELEASE_FREEZE" if status == "ACCEPTED" => {
                let freeze = string(&action.request, "freeze_id")?;
                case.mark_freeze(freeze, "RELEASED");
                for mut original in super::cases(run, false).await? {
                    if original.id != action.case_id && original.mark_freeze(freeze, "RELEASED") {
                        original.save(run, true).await?;
                    }
                }
                case.record["release_accepted"] = json!(true);
                result_label = "ACCEPTED";
            }
            "WATCH_ACCOUNT" => {
                result_label = "WATCHING";
            }
            "ESCALATE" => {
                result_label = if status == "APPROVED" {
                    "APPROVED"
                } else {
                    "REFUSED"
                };
            }
            "REQUEST_FREEZE" | "CONFIRM_FREEZE" | "RELEASE_FREEZE" => {
                if let (Some(reason), Some(basis)) =
                    (result["reason"].as_str(), action.request["basis"].as_str())
                {
                    self.policies
                        .rejection(run, &action.bank, basis, action.id, reason)
                        .await?;
                }
                result_label = "REJECTED";
            }
            _ => (),
        }
        let key = format!("action:{}:result", action.id);
        case.step(
            &key,
            at,
            &action.bank,
            kind,
            "City returned a result",
            result_label,
            rejection_reason(result["reason"].as_str()),
            None,
        );
        action_citations(&mut case, &key, &action.request);
        let mut tx = run.city.pool.begin().await?;
        let stored = match kind {
            "ESCALATE" if result_label == "APPROVED" => json!({"approval":result["evidence_id"]}),
            "WATCH_ACCOUNT" => json!({"ends_at":result["ends_at"]}),
            _ => json!({"status":result_label}),
        };
        sqlx::query("UPDATE engine_actions SET state='done',summary=$2 WHERE id=$1")
            .bind(action.id)
            .bind(stored)
            .execute(&mut *tx)
            .await?;
        case.store(run.id, dirty, &mut tx).await?;
        tx.commit().await?;
        Ok(())
    }
}

async fn reconcile_action_result(
    run: &CityRun,
    n: i64,
    id: &str,
    event: &Value,
) -> Result<Option<Action>, Error> {
    let result = &event["result"];
    if result["status"] != "ACCEPTED" {
        return Ok(None);
    }
    let Some(freeze_id) = result["freeze_id"].as_str() else {
        return Ok(None);
    };
    let unbound: bool = sqlx::query_scalar(
        "SELECT EXISTS (
            SELECT 1 FROM engine_actions a JOIN engine_cases c ON c.id=a.case_id
            JOIN city_writes w ON w.run_id=c.run_id AND w.intent='engine-action:'||a.id
            WHERE c.run_id=$1 AND a.state='queued' AND a.city_action IS NULL
              AND w.state IN ('sending','uncertain')
         ) AND NOT EXISTS (
            SELECT 1 FROM engine_actions a JOIN engine_cases c ON c.id=a.case_id
            WHERE c.run_id=$1 AND a.city_action=$2
         ) AND NOT EXISTS (
            SELECT 1 FROM city_writes WHERE run_id=$1 AND receipt->'Accepted'->>'action_id'=$2
         )",
    )
    .bind(run.id)
    .bind(id)
    .fetch_one(&run.city.pool)
    .await?;
    if !unbound {
        return Ok(None);
    }
    let city = match run.action_state(id).await {
        Err(Error::Rejected {
            status: 404,
            code: ErrorCode::ActionNotFound,
        }) => return Ok(None),
        result => result?,
    };
    if city.action_id != id {
        return Err(Error::InvalidResponse);
    }
    let kind = city.action_type.as_str();
    if !matches!(kind, "REQUEST_FREEZE" | "CONFIRM_FREEZE" | "RELEASE_FREEZE") {
        return Ok(None);
    }
    let mut candidates = sqlx::query_as::<_, Action>(
        "SELECT a.id,a.case_id,a.bank,a.request,a.city_action,c.state AS case_state FROM engine_actions a
         JOIN engine_cases c ON c.id=a.case_id
         JOIN city_writes w ON w.run_id=c.run_id AND w.intent='engine-action:'||a.id
         WHERE c.run_id=$1 AND c.city_case=$2 AND a.request->>'type'=$3
           AND a.state='queued' AND a.city_action IS NULL AND w.state IN ('sending','uncertain')",
    ).bind(run.id).bind(&city.case_id).bind(kind).fetch_all(&run.city.pool).await?;
    if candidates.is_empty() {
        return Ok(None);
    }
    let freeze = match run.freeze(freeze_id).await {
        Err(Error::Rejected {
            status: 404,
            code: ErrorCode::FreezeNotFound,
        }) => return Ok(None),
        result => result?,
    };
    if freeze.freeze_id != freeze_id
        || !matches!(freeze.kind.as_str(), "TEMPORARY" | "PERMANENT")
        || result["kind"]
            .as_str()
            .is_some_and(|kind| kind != freeze.kind)
    {
        return Ok(None);
    }
    if kind == "RELEASE_FREEZE" {
        // A release cites a separate rule, and its result does not include the hold's kind.
        let prior_hold: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM engine_cases WHERE run_id=$1
             AND state->'record'->'freezes' @> $2::jsonb)",
        )
        .bind(run.id)
        .bind(
            json!([{"id":freeze_id,"account":freeze.account_id,"amount":freeze.amount,
            "kind":freeze.kind,"basis":freeze.basis}]),
        )
        .fetch_one(&run.city.pool)
        .await?;
        if !prior_hold || freeze.status != "RELEASED" {
            return Ok(None);
        }
    }
    candidates.retain(|action| {
        let request = &action.request;
        request["account_id"] == freeze.account_id
            && request["amount"] == freeze.amount
            && (kind == "RELEASE_FREEZE"
                || freeze
                    .basis
                    .as_deref()
                    .is_some_and(|basis| request["basis"] == basis))
            && match kind {
                "REQUEST_FREEZE" => {
                    result["kind"] == freeze.kind
                        && request["temporary"].as_bool().unwrap_or(false)
                            == (freeze.kind == "TEMPORARY")
                }
                "CONFIRM_FREEZE" => {
                    request["freeze_id"] == freeze_id && freeze.kind == "PERMANENT"
                }
                _ => request["freeze_id"] == freeze_id,
            }
    });
    if candidates.is_empty() {
        return Ok(None);
    }
    let at = string(event, "at")?;
    if candidates.len() > 1 {
        let ids: Vec<i64> = candidates.iter().map(|row| row.id).collect();
        let action = candidates.pop().expect("non-empty candidates");
        let dirty: bool = sqlx::query_scalar("SELECT dirty FROM engine_cases WHERE id=$1")
            .bind(&action.case_id)
            .fetch_one(&run.city.pool)
            .await?;
        let mut case = Case::decode(action.case_state)?;
        case.record["unsure"] = json!(true);
        case.step(
            &format!("event:{n}"),
            at,
            &case.bank.clone(),
            kind,
            "City returned a result for an unconfirmed request",
            "UNCERTAIN",
            "More than one sent request matches this City result.",
            None,
        );
        let mut tx = run.city.pool.begin().await?;
        sqlx::query(
            "UPDATE engine_actions SET state='done', summary=$2
             WHERE id = ANY($1) AND state='queued' AND city_action IS NULL",
        )
        .bind(&ids)
        .bind(json!({"status": "UNCERTAIN", "action_id": id}))
        .execute(&mut *tx)
        .await?;
        case.store(run.id, dirty, &mut tx).await?;
        tx.commit().await?;
        return Ok(None);
    }
    let action = candidates.pop().expect("single candidate");
    crate::runtime::parse_time(&city.ready_at)?;
    // The run's poll lock serializes dispatch and event processing.
    let bound = sqlx::query(
        "UPDATE engine_actions SET state='pending',city_action=$2,ready_city=$3
         WHERE id=$1 AND state='queued' AND city_action IS NULL",
    )
    .bind(action.id)
    .bind(id)
    .bind(&city.ready_at)
    .execute(&run.city.pool)
    .await?;
    if bound.rows_affected() != 1 {
        return Err(Error::InProgress);
    }
    Ok(Some(action))
}

async fn defer(run: &CityRun, id: i64, sec: i32) -> Result<(), Error> {
    sqlx::query(
        "UPDATE engine_actions SET retry_at=clock_timestamp()+$2*interval '1 second' WHERE id=$1",
    )
    .bind(id)
    .bind(sec)
    .execute(&run.city.pool)
    .await?;
    Ok(())
}

fn action_citations(case: &mut Case, key: &str, request: &Value) {
    let basis: Vec<_> = request["basis"].as_str().into_iter().collect();
    // A cross-bank action can rely on testimony elsewhere in the case; portal
    // steps show only documents here, not another bank's evidence IDs.
    case.cite(key, &basis, &[], None);
    let proof: Vec<_> = request["evidence"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    if !proof.is_empty()
        && let Some(step) = case.record["steps"]
            .as_array_mut()
            .and_then(|steps| steps.iter_mut().find(|step| step["key"] == key))
    {
        step["action_evidence"] = json!(proof);
    }
}

fn rejection_reason(reason: Option<&str>) -> &'static str {
    match reason {
        Some("BASIS_INVALID") => "The bank did not recognize the cited rule.",
        Some("EVIDENCE_MISSING" | "POLICE_REPORT_REQUIRED") => "The bank needs more evidence.",
        Some("OVER_LIMIT" | "DUPLICATE_REQUEST") => "Bank limits prevented the request.",
        Some("WRONG_CHANNEL") => "The bank rejected the dispatch channel.",
        Some("INSUFFICIENT_BALANCE") => "The bank did not see enough unfrozen money.",
        Some("FREEZE_ENDED") => "The lock had already ended.",
        _ => "The outcome came from the City API.",
    }
}

fn to_city<'a>(request: &'a Value, evidence: &'a [&'a str]) -> Result<ActionRequest<'a>, Error> {
    let text = |key| string(request, key);
    let amount = || {
        request["amount"]
            .as_i64()
            .filter(|amount| *amount > 0)
            .ok_or(Error::InvalidResponse)
    };
    Ok(match text("type")? {
        "WATCH_ACCOUNT" => ActionRequest::WatchAccount {
            account_id: text("account_id")?,
            minutes: 30,
        },
        "ASK_CALLER" => ActionRequest::AskCaller {
            info: match text("info")? {
                "TRANSACTION_ID" => CallerInfo::TransactionId,
                "AMOUNT_AND_TIME" => CallerInfo::AmountAndTime,
                "RECIPIENT" => CallerInfo::Recipient,
                "SOURCE_OF_MONEY" => CallerInfo::SourceOfMoney,
                "HOW_IT_HAPPENED" => CallerInfo::HowItHappened,
                "PAYMENT_PROOF" => CallerInfo::PaymentProof,
                "POLICE_REPORT" => CallerInfo::PoliceReport,
                "ONE_TIME_CODE" => CallerInfo::OneTimeCode,
                "RECENT_ACTIVITY" => CallerInfo::RecentActivity,
                _ => return Err(Error::InvalidResponse),
            },
            message_id: request["message_id"].as_str(),
        },
        "SEND_CODE" => ActionRequest::SendCode {
            account_id: text("account_id")?,
        },
        "ESCALATE" => ActionRequest::Escalate {
            account_id: text("account_id")?,
            amount: amount()?,
            evidence,
        },
        "REQUEST_FREEZE" => ActionRequest::RequestFreeze {
            account_id: text("account_id")?,
            amount: amount()?,
            basis: text("basis")?,
            evidence,
            channel: (request["channel"] == "NIGHT").then_some(FreezeChannel::Night),
        },
        "CONFIRM_FREEZE" => ActionRequest::ConfirmFreeze {
            freeze_id: text("freeze_id")?,
            basis: text("basis")?,
            evidence,
        },
        "RELEASE_FREEZE" => ActionRequest::ReleaseFreeze {
            freeze_id: text("freeze_id")?,
            reason: text("reason")?,
            evidence,
        },
        _ => return Err(Error::InvalidResponse),
    })
}
