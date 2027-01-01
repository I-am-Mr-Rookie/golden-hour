mod actions;
mod casework;
mod fraud;
mod judgments;
mod policies;
mod rule_change;

use crate::{
    ai::{AiClient, Language, Usage},
    city::{CityRun, Error},
    runtime::Clock,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{PgPool, Postgres, Transaction};
use std::sync::Arc;

#[derive(Clone)]
pub(crate) struct Engine {
    pub(crate) ai: Option<Arc<AiClient>>,
    pub(crate) policies: policies::Policies,
    judgments: Arc<judgments::Jobs>,
    decision_required: bool,
}

impl Engine {
    pub(crate) fn new(pool: PgPool, ai: Option<AiClient>) -> Self {
        // An explicitly requested but unavailable decision provider must not open the legacy permanent path.
        let decision_required = std::env::var_os("AI_DECISION_MODEL")
            .is_some_and(|value| !value.is_empty())
            || ai.as_ref().is_some_and(AiClient::decision_enabled);
        Self {
            ai: ai.map(Arc::new),
            decision_required,
            policies: policies::Policies::new(pool),
            judgments: Default::default(),
        }
    }

    pub(crate) async fn event(
        &self,
        run: &CityRun,
        n: i64,
        kind: &str,
        event: &Value,
        clock: Option<&Clock>,
    ) -> Result<(), Error> {
        if matches!(kind, "BANK_JOINED" | "RUN_STARTED") {
            return Ok(());
        }
        let Some(clock) = clock else {
            return Err(Error::InvalidResponse);
        };
        match kind {
            "MESSAGE" => self.message(run, n, event, clock).await?,
            "ACTION_RESULT" => self.action_event(run, n, event).await?,
            "CALLER_UPDATE" => {
                if let Some(mut case) = case_for_message(run, string(event, "message_id")?).await? {
                    case.caller_evidence(
                        string(event, "message_id")?,
                        string(event, "info")?,
                        string(event, "at")?,
                        event,
                    );
                    case.step(
                        &format!("event:{n}"),
                        string(event, "at")?,
                        &case.bank.clone(),
                        "CALLER_UPDATE",
                        "Caller supplied an answer",
                        "RECEIVED",
                        "Caller evidence is a claim until checked.",
                        None,
                    );
                    case.save(run, true).await?;
                }
            }
            "TRANSFER_SEEN" => {
                if let Some((mut case, request)) =
                    actions::case_for_action(run, string(event, "action_id")?).await?
                    && request["type"] == "WATCH_ACCOUNT"
                    && request["account_id"] == event["account_id"]
                {
                    case.step(
                        &format!("event:{n}"),
                        string(event, "at")?,
                        &case.bank.clone(),
                        "TRACE",
                        "New transfer on a watched account",
                        "RECHECK",
                        "The trace will be rebuilt from bank records.",
                        None,
                    );
                    case.save(run, true).await?;
                }
            }
            "FREEZE_LAPSED" => {
                let freeze = string(event, "freeze_id")?;
                for mut case in cases(run, false).await? {
                    if let Some(row) = case.record["freezes"]
                        .as_array_mut()
                        .into_iter()
                        .flatten()
                        .find(|row| {
                            row["id"] == freeze
                                && row["account"] == event["account_id"]
                                && row["amount"] == event["amount"]
                                && row["kind"] == "TEMPORARY"
                                && matches!(row["status"].as_str(), Some("ACTIVE" | "UNDER_REVIEW"))
                        })
                    {
                        row["lapsed_at"] = event["at"].clone();
                        row["status"] = json!("LAPSED");
                        case.next_hold_review = Some(string(event, "at")?.to_owned());
                        case.update_frozen();
                        let bank = case.freeze_bank(freeze).to_owned();
                        case.step(
                            &format!("event:{n}"),
                            string(event, "at")?,
                            &bank,
                            "FREEZE",
                            "Temporary freeze ended",
                            "LAPSED",
                            "The bank removed the temporary lock.",
                            None,
                        );
                        case.save(run, true).await?;
                    }
                }
            }
            "RULE_CHANGE" => {
                let bank = string(event, "bank")?;
                for mut case in cases(run, false).await? {
                    if case.record["banks"]
                        .as_array()
                        .is_none_or(|banks| !banks.iter().any(|item| item == bank))
                    {
                        continue;
                    }
                    for freeze in event["freezes_under_review"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                    {
                        if case.freeze_bank(freeze) == bank {
                            case.mark_freeze(freeze, "UNDER_REVIEW");
                        }
                    }
                    case.step(
                        &format!("event:{n}"),
                        string(event, "at")?,
                        bank,
                        "RULE_CHANGE",
                        "The bank changed its rule",
                        "HELD",
                        "The old basis is withdrawn. The replacement is being checked.",
                        None,
                    );
                    case.save(run, true).await?;
                }
                sqlx::query(
                    "INSERT INTO engine_rule_reads(run_id,n) VALUES($1,$2) ON CONFLICT DO NOTHING",
                )
                .bind(run.id)
                .bind(n)
                .execute(&run.city.pool)
                .await?;
            }
            "RUN_ENDED" => {
                for mut case in cases(run, true).await? {
                    case.record["status"] = json!("RUN_ENDED");
                    case.record["urgent"] = json!(false);
                    case.record["unsure"] = json!(true);
                    case.step(
                        &format!("event:{n}"),
                        string(event, "at")?,
                        &case.bank.clone(),
                        "CLOSE",
                        "City clock ended",
                        "NOT_CLOSED",
                        "No close acknowledgment was received before the run ended.",
                        None,
                    );
                    case.save(run, false).await?;
                }
            }
            _ => return Err(Error::InvalidResponse),
        }
        Ok(())
    }

    pub(crate) async fn advance(&self, run: &CityRun, clock: &Clock) -> Result<(), Error> {
        if clock.ended() {
            return Ok(());
        }
        if !clock.closing() {
            self.dispatch(run, clock).await?;
        }
        let near_end = clock.closing();
        let pending: Vec<Value> = sqlx::query_scalar(
            "SELECT state FROM engine_cases WHERE run_id=$1 AND (dirty OR ($2 AND NOT closed) OR (NOT closed
                 AND (state->>'next_judge_review' IS NULL OR (state->>'next_judge_review')::timestamptz <= $3::timestamptz)
                 AND EXISTS (
                 SELECT 1 FROM engine_actions a WHERE a.case_id=engine_cases.id AND request->>'type'='WATCH_ACCOUNT'
                 AND summary->>'expiry_checked' IS NULL
                 AND summary->>'ends_at' IS NOT NULL AND (summary->>'ends_at')::timestamptz <= $3::timestamptz
                 AND NOT EXISTS (SELECT 1 FROM engine_actions b WHERE b.case_id=a.case_id AND b.id>a.id
                    AND b.request->>'type'='WATCH_ACCOUNT' AND b.request->>'account_id'=a.request->>'account_id')
             )) OR COALESCE((state->>'next_hold_review')::timestamptz <= $3::timestamptz,false)
                 OR (NOT closed AND COALESCE((state->>'next_judge_review')::timestamptz <= $3::timestamptz,false)))
             ORDER BY COALESCE((state->>'next_hold_review')::timestamptz <= $3::timestamptz,false) DESC,
               NOT closed DESC, id LIMIT 8",
        ).bind(run.id).bind(near_end).bind(clock.at.to_rfc3339()).fetch_all(&run.city.pool).await?;
        for raw in pending {
            if clock.ended() {
                break;
            }
            let mut case = Case::decode(raw)?;
            if clock.closing() {
                if !case.closed {
                    self.collect_judgments(run, &mut case, clock).await?;
                    self.finish(run, &mut case, clock).await?;
                }
                continue;
            }
            if let Err(error) = self.investigate(run, &mut case, clock).await {
                if matches!(error, Error::Storage) {
                    return Err(error);
                }
                case.step(
                    "investigation-unavailable",
                    &clock.at.to_rfc3339(),
                    &case.bank.clone(),
                    "TRACE",
                    "Investigation paused",
                    "HELD",
                    "A lookup failed; no new action is justified.",
                    None,
                );
                case.assessments.clear();
                case.next_judge_review =
                    Some((clock.at + chrono::TimeDelta::minutes(1)).to_rfc3339());
                case.save(run, false).await?;
                continue;
            }
            sqlx::query("UPDATE engine_actions SET summary=summary || '{\"expiry_checked\":true}'::jsonb
                WHERE case_id=$1 AND request->>'type'='WATCH_ACCOUNT' AND summary->>'expiry_checked' IS NULL
                AND (summary->>'ends_at')::timestamptz <= $2::timestamptz")
                .bind(&case.id).bind(clock.at.to_rfc3339()).execute(&run.city.pool).await?;
        }
        if !clock.closing() {
            self.dispatch(run, clock).await?;
        }
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
struct Case {
    id: String,
    city_case: String,
    opened_n: i64,
    bank: String,
    customer: String,
    message: String,
    language: Language,
    intent: crate::ai::Intent,
    source_accounts: Vec<String>,
    reference: Option<String>,
    root: Option<String>,
    receiver: Option<String>,
    amount_claim: Option<i64>,
    claim_time: Option<String>,
    claim_recipient: Option<String>,
    release_account: Option<String>,
    evidence: Vec<EvidenceEntry>,
    #[serde(default)]
    assessments: Vec<Assessment>,
    #[serde(default)]
    next_hold_review: Option<String>,
    #[serde(default)]
    next_judge_review: Option<String>,
    #[serde(default)]
    intent_conflict: bool,
    closed: bool,
    record: Value,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
enum AssessmentTier {
    Involved,
    Suspected,
    Uncertain,
    Honest,
}

impl AssessmentTier {
    fn label(self) -> &'static str {
        match self {
            Self::Involved => "INVOLVED",
            Self::Suspected => "SUSPECTED",
            Self::Uncertain => "UNCERTAIN",
            Self::Honest => "HONEST",
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Assessment {
    bank: String,
    account: String,
    key: String,
    tier: AssessmentTier,
    model_involved: bool,
    #[serde(default)]
    model_checked: bool,
    #[serde(default)]
    decision_involved: bool,
    #[serde(default)]
    sol_asked: bool,
    #[serde(default)]
    decision_fallback: bool,
    #[serde(default)]
    independent_signals: u8,
}

impl Assessment {
    fn requires_decision(&self, enabled: bool) -> bool {
        enabled && !self.decision_fallback
    }
}

#[derive(Serialize, Deserialize)]
struct EvidenceEntry {
    message: String,
    info: String,
    id: String,
    files: Vec<String>,
    checked_file: Option<bool>,
}

impl Case {
    fn assessment(&self, bank: &str, account: &str) -> Option<&Assessment> {
        self.assessments
            .iter()
            .find(|assessment| assessment.bank == bank && assessment.account == account)
    }

    fn assess(&mut self, assessment: Assessment) {
        if let Some(current) = self.assessments.iter_mut().find(|current| {
            current.bank == assessment.bank && current.account == assessment.account
        }) {
            *current = assessment;
        } else {
            self.assessments.push(assessment);
        }
    }

    fn decode(raw: Value) -> Result<Self, Error> {
        serde_json::from_value(raw).map_err(|_| Error::Storage)
    }

    fn add_bank(&mut self, bank: &str) {
        if matches!(bank, "BCB" | "DOEL" | "NEON" | "OHB" | "SKY") {
            let banks = self.record["banks"]
                .as_array_mut()
                .expect("case projection shape");
            if !banks.iter().any(|value| value == bank) {
                banks.push(json!(bank));
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn step(
        &mut self,
        key: &str,
        at: &str,
        bank: &str,
        kind: &str,
        title: &str,
        result: &str,
        reason: &str,
        usage: Option<&Usage>,
    ) {
        let steps = self.record["steps"]
            .as_array_mut()
            .expect("case projection shape");
        if let Some(previous) = steps.iter_mut().find(|step| step["key"] == key) {
            let repeat = previous["repeat_count"].as_u64().unwrap_or(1);
            previous["repeat_count"] = json!(repeat.saturating_add(1));
            return;
        }
        let cost = usage.map_or(0.0, |u| u.cost_microusd as f64 / 1_000_000.0);
        steps.push(json!({"key":key,"n":steps.len()+1,"at":at,"bank":bank,"kind":kind,
            "title":title,"result":result,"reason":reason,"documents":[],"evidence":[],
            "model":usage.map(|u| &u.model), "input_tokens":usage.map(|u| u.input_tokens),
            "output_tokens":usage.map(|u| u.output_tokens),"cached_tokens":usage.map(|u|u.cached_tokens),
            "estimated":usage.map(|u|u.estimated),"cost_usd":cost,"usage":usage}));
        self.record["llm_cost_usd"] =
            json!(self.record["llm_cost_usd"].as_f64().unwrap_or_default() + cost);
    }

    fn cite(&mut self, key: &str, documents: &[&str], evidence: &[&str], unsure: Option<&str>) {
        if let Some(step) = self.record["steps"]
            .as_array_mut()
            .and_then(|steps| steps.iter_mut().find(|step| step["key"] == key))
        {
            step["documents"] = json!(documents);
            step["evidence"] = json!(evidence);
            step["unsure"] = json!(unsure);
        }
    }

    fn talk(&mut self, at: &str, bank: &str, from: &str, text: &str, evidence: &[&str]) {
        let turns = self
            .record
            .as_object_mut()
            .expect("case projection shape")
            .entry("talk")
            .or_insert_with(|| json!([]));
        turns
            .as_array_mut()
            .expect("case conversation shape")
            .push(json!({"at":at,"bank":bank,"from":from,"text":text,"evidence":evidence}));
    }

    fn caller_evidence(&mut self, message: &str, info: &str, at: &str, result: &Value) {
        let Some(id) = result["evidence_id"].as_str().filter(|id| !id.is_empty()) else {
            return;
        };
        if self.evidence.iter().any(|entry| entry.id == id) {
            return;
        }
        let bank = self.record["callers"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|caller| caller["message_id"] == message)
            .and_then(|caller| caller["bank"].as_str())
            .or_else(|| (message == self.message).then_some(self.bank.as_str()));
        if let Some(bank) = bank.map(str::to_owned) {
            if info == "ONE_TIME_CODE" {
                self.talk(
                    at,
                    &bank,
                    "CALLER",
                    "One-time code submitted (hidden).",
                    &[],
                );
            } else {
                let text = result["text"]
                    .as_str()
                    .filter(|text| !text.trim().is_empty())
                    .unwrap_or("Caller supplied evidence without a written answer.");
                self.talk(at, &bank, "CALLER", text, &[id]);
            }
        }
        let files = result["attachments"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|file| file["id"].as_str().map(str::to_owned))
            .collect();
        self.evidence.push(EvidenceEntry {
            message: message.into(),
            info: info.into(),
            id: id.into(),
            files,
            checked_file: None,
        });
        if self.reference.is_none() && message == self.message && info == "TRANSACTION_ID" {
            self.reference = result["text"]
                .as_str()
                .and_then(transfer_reference)
                .map(str::to_owned);
        }
    }

    fn mark_freeze(&mut self, id: &str, status: &str) -> bool {
        let Some(freeze) = self.record["freezes"]
            .as_array_mut()
            .and_then(|rows| rows.iter_mut().find(|freeze| freeze["id"] == id))
        else {
            return false;
        };
        freeze["status"] = json!(status);
        self.update_frozen();
        true
    }

    fn update_frozen(&mut self) {
        let qualifying: i64 = self.record["freezes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|freeze| freeze["status"] == "ACTIVE" && freeze["kind"] == "PERMANENT")
            .filter_map(|freeze| freeze["amount"].as_i64())
            .fold(0, i64::saturating_add);
        self.record["frozen"] =
            json!(qualifying.min(self.record["stolen"].as_i64().unwrap_or_default()));
        self.update_account_frozen();
    }

    fn update_account_frozen(&mut self) {
        let Some(accounts) = self.record.get_mut("accounts") else {
            return;
        };
        let mut accounts = accounts.take();
        let freezes = self.record["freezes"]
            .as_array()
            .expect("case freezes shape");
        for account in accounts.as_array_mut().expect("case accounts shape") {
            let frozen = freezes
                .iter()
                .filter(|freeze| {
                    freeze["bank"] == account["bank"]
                        && freeze["account"] == account["account"]
                        && matches!(freeze["status"].as_str(), Some("ACTIVE" | "UNDER_REVIEW"))
                })
                .filter_map(|freeze| freeze["amount"].as_i64())
                .fold(0, i64::saturating_add);
            account["frozen"] = json!(frozen);
        }
        self.record["accounts"] = accounts;
    }

    fn freeze_bank(&self, id: &str) -> &str {
        self.record["freezes"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|f| f["id"] == id)
            .and_then(|f| f["bank"].as_str())
            .unwrap_or(&self.bank)
    }

    async fn save(&self, run: &CityRun, dirty: bool) -> Result<(), Error> {
        let mut tx = run.city.pool.begin().await?;
        self.store(run.id, dirty, &mut tx).await?;
        tx.commit().await?;
        Ok(())
    }

    async fn store(
        &self,
        run: i64,
        dirty: bool,
        tx: &mut Transaction<'_, Postgres>,
    ) -> Result<(), Error> {
        let state = serde_json::to_value(self).map_err(|_| Error::Storage)?;
        sqlx::query(
            "INSERT INTO engine_cases (id,run_id,city_case,root_ref,receiver,dirty,closed,state)
                     VALUES ($1,$2,$3,$4,$5,$6,$7,$8) ON CONFLICT (id) DO UPDATE SET
                     root_ref=$4,receiver=$5,dirty=$6,closed=$7,state=$8",
        )
        .bind(&self.id)
        .bind(run)
        .bind(&self.city_case)
        .bind(&self.root)
        .bind(&self.receiver)
        .bind(dirty)
        .bind(self.closed)
        .bind(state)
        .execute(&mut **tx)
        .await?;
        project(run, &self.id, &self.record, tx).await?;
        Ok(())
    }
}

async fn project(
    run: i64,
    id: &str,
    record: &Value,
    tx: &mut Transaction<'_, Postgres>,
) -> Result<(), Error> {
    sqlx::query(
        "INSERT INTO case_records (run_id,id,record) VALUES ($1,$2,
            CASE WHEN jsonb_array_length($3::jsonb->'steps') > 120 THEN jsonb_set($3,'{steps}',
                (SELECT jsonb_agg(step ORDER BY n) FROM jsonb_array_elements($3->'steps') WITH ORDINALITY s(step,n)
                 WHERE n > jsonb_array_length($3->'steps') - 120))
            ELSE $3 END)
            ON CONFLICT (id) DO UPDATE SET record=excluded.record,updated_at=clock_timestamp()",
    )
    .bind(run)
    .bind(id)
    .bind(record)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn cases(run: &CityRun, open_only: bool) -> Result<Vec<Case>, Error> {
    let rows: Vec<Value> = sqlx::query_scalar(
        "SELECT state FROM engine_cases WHERE run_id=$1 AND (NOT $2 OR NOT closed) ORDER BY id",
    )
    .bind(run.id)
    .bind(open_only)
    .fetch_all(&run.city.pool)
    .await?;
    rows.into_iter().map(Case::decode).collect()
}

async fn case_for_message(run: &CityRun, id: &str) -> Result<Option<Case>, Error> {
    let row: Option<Value> = sqlx::query_scalar("SELECT c.state FROM engine_cases c JOIN engine_callers m ON m.case_id=c.id WHERE m.run_id=$1 AND m.message_id=$2")
        .bind(run.id).bind(id).fetch_optional(&run.city.pool).await?;
    row.map(Case::decode).transpose()
}

fn string<'a>(value: &'a Value, key: &str) -> Result<&'a str, Error> {
    value[key]
        .as_str()
        .filter(|value| !value.is_empty())
        .ok_or(Error::InvalidResponse)
}

fn transfer_reference(text: &str) -> Option<&str> {
    text.split(|c: char| !c.is_ascii_alphanumeric() && c != '-')
        .find(|token| {
            token.strip_prefix("TX-").is_some_and(|id| {
                !id.is_empty() && id.len() <= 64 && id.bytes().any(|b| b.is_ascii_alphanumeric())
            })
        })
}
