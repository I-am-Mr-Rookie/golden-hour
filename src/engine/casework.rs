use super::{
    Case, Engine,
    actions::queue,
    case_for_message, cases,
    policies::{ask, incoming, proof_for},
    string, transfer_reference,
};
use crate::{
    ai::{self, BudgetScope, Claim, Disposition, Intent, Language},
    assistance,
    city::{Account, AccountView, CityRun, CloseCase, Error, ErrorCode, Outcome},
    runtime::{Clock, parse_time},
    trace::{self, AccountKey, Lookup, TraceState},
};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

impl Engine {
    pub(super) async fn message(
        &self,
        run: &CityRun,
        n: i64,
        message: &Value,
        clock: &Clock,
    ) -> Result<(), Error> {
        let id = string(message, "id")?;
        if case_for_message(run, id).await?.is_some() {
            return Ok(());
        }
        let bank = string(message, "bank")?;
        let text = message["text"].as_str().ok_or(Error::InvalidResponse)?;
        let customer = string(&message["customer"], "id")?;
        let authorized = message["customer"]["accounts"]
            .as_array()
            .ok_or(Error::InvalidResponse)?;
        let scope = run.id.to_string();
        let budget = BudgetScope {
            caller: customer,
            run: &scope,
        };
        let existing_reply: Option<String> =
            sqlx::query_scalar("SELECT reply FROM engine_replies WHERE run_id=$1 AND n=$2")
                .bind(run.id)
                .bind(n)
                .fetch_optional(&run.city.pool)
                .await?;
        if let Some(reply) = existing_reply {
            return send_reply(run, n, id, &reply, clock).await;
        }
        let mut claim = Claim {
            language: language(text),
            ..Claim::default()
        };
        let mut usage = None;
        if let Some(ai) = self.ai.as_deref().filter(|_| !clock.closing()) {
            let pdf = if let Some(file) = message["attachments"]
                .as_array()
                .and_then(|files| files.first())
                .and_then(|file| file["id"].as_str())
            {
                run.file(file)
                    .await
                    .ok()
                    .filter(|bytes| bytes.len() <= 4 * 1024 * 1024)
            } else {
                None
            };
            let read = ai.read(budget, text, pdf.as_deref()).await;
            claim = read.value;
            usage = read.usage;
        }
        if claim.intent == Intent::Question {
            let docs = self
                .policies
                .question_documents(run, bank, clock.at)
                .await?;
            let reply = assistance::question(
                &run.city.pool,
                self.ai.as_deref(),
                budget,
                bank,
                text,
                claim.language,
                &docs,
            )
            .await;
            persist_reply(run, n, &reply.value, usage.as_ref(), reply.usage.as_ref()).await?;
            return send_reply(run, n, id, &reply.value, clock).await;
        }
        if matches!(claim.intent, Intent::Spam | Intent::GoodsDispute) {
            let reply = ai::caller_receipt(claim.language);
            persist_reply(run, n, &reply, usage.as_ref(), None).await?;
            return send_reply(run, n, id, &reply, clock).await;
        }
        let reference = message["transfer_ref"]
            .as_str()
            .or(claim.transfer_id.as_deref())
            .or_else(|| transfer_reference(text));
        let mut merged = None;
        if claim.intent == Intent::Theft
            && let Some(reference) = reference
        {
            let row: Option<Value> = sqlx::query_scalar(
                "SELECT state FROM engine_cases WHERE run_id=$1 AND root_ref=$2 AND NOT closed",
            )
            .bind(run.id)
            .bind(reference)
            .fetch_optional(&run.city.pool)
            .await?;
            if let Some(row) = row {
                let case = Case::decode(row)?;
                // Same reference alone does not authorize a caller or case access.
                if customer == case.customer
                    && authorized
                        .iter()
                        .any(|account| Some(account) == case.record.get("source_account"))
                {
                    merged = Some(case);
                }
            }
        }
        let city_case = if clock.ended_before_write(run).await? {
            format!("unopened:{n}")
        } else if let Some(case) = &merged {
            reconcile_case(run, n, id, Some(&case.city_case)).await?
        } else {
            reconcile_case(run, n, id, None).await?
        };
        let intent = if claim.intent == Intent::Other && reference.is_some() && explicit_theft(text)
        {
            Intent::Theft
        } else {
            claim.intent
        };
        let mut case = merged.unwrap_or_else(|| Case {
            id:format!("c_{}_{}",run.id,n), city_case, opened_n:n, bank:bank.into(), customer:customer.into(),
            message:id.into(), language:claim.language, intent, source_accounts:authorized.iter().filter_map(|a| a.as_str().map(str::to_owned)).collect(),
            amount_claim:claim.amount.filter(|amount| *amount > 0),
            claim_time:claim.time.filter(|value| parse_time(value).is_ok()),
            claim_recipient:claim.recipient.filter(|recipient| known_account(recipient)),
            release_account:claim.account.filter(|account| known_account(account)),
            reference:reference.map(str::to_owned), root:None, receiver:None, evidence:Vec::new(), closed:false,
            record:json!({"id":format!("c_{}_{}",run.id,n),"run":run.external_id(),"status":"OPEN",
                "outcome":null,"urgent":intent==Intent::Theft,"unsure":true,"banks":[bank],"stolen":0,"frozen":0,
                "cash_out":0,"llm_cost_usd":0,"callers":[],"steps":[],"freezes":[],"money":[],"linked":[],"corrections":[]}),
        });
        case.add_bank(bank);
        case.record["callers"]
            .as_array_mut()
            .expect("case projection shape")
            .push(json!({"bank":bank,"language":claim.language}));
        case.step(
            &format!("event:{n}"),
            string(message, "at")?,
            bank,
            "READ",
            "Caller report received",
            "UNVERIFIED",
            "The text and files are claims, not proof of ownership or loss.",
            usage.as_ref(),
        );
        let mut tx = run.city.pool.begin().await?;
        case.store(run.id, true, &mut tx).await?;
        sqlx::query("INSERT INTO engine_callers(run_id,message_id,case_id) VALUES($1,$2,$3) ON CONFLICT DO NOTHING")
            .bind(run.id).bind(id).bind(&case.id).execute(&mut *tx).await?;
        tx.commit().await?;
        Ok(())
    }

    pub(super) async fn investigate(
        &self,
        run: &CityRun,
        case: &mut Case,
        clock: &Clock,
    ) -> Result<(), Error> {
        if case.intent == Intent::ReleaseRequest {
            return self.release(run, case, clock).await;
        }
        if case.intent == Intent::Other || case.reference.is_none() {
            ask(run, case, "TRANSACTION_ID").await?;
            ask(run, case, "HOW_IT_HAPPENED").await?;
        }
        if case.intent == Intent::Other && case.reference.is_some() {
            let n: Option<Value> = sqlx::query_scalar("SELECT e.payload->'result' FROM city_events e JOIN engine_actions a
                ON a.city_action=e.payload->>'action_id' WHERE e.run_id=$1 AND a.case_id=$2
                AND a.request->>'info'='HOW_IT_HAPPENED' AND e.payload->'result'->>'status'='AVAILABLE' ORDER BY e.n DESC LIMIT 1")
                .bind(run.id).bind(&case.id).fetch_optional(&run.city.pool).await?;
            if n.as_ref()
                .and_then(|v| v["text"].as_str())
                .is_some_and(explicit_theft)
            {
                case.intent = Intent::Theft;
            }
        }
        if case.intent != Intent::Theft || case.reference.is_none() {
            return case.save(run, false).await;
        }
        let reference = case.reference.clone().ok_or(Error::InvalidResponse)?;
        let root = match checked_root(run, case, &reference).await {
            Ok(root) => root,
            Err(
                Error::Rejected {
                    code: ErrorCode::TransferNotFound,
                    ..
                }
                | Error::InvalidResponse,
            ) => None,
            Err(error) => return Err(error),
        };
        let Some((claim, transfer, source)) = root else {
            case.step(
                "owner-check",
                &clock.at.to_rfc3339(),
                &case.bank.clone(),
                "VERIFY",
                "Transfer could not be verified",
                "HELD",
                "The transfer or caller ownership did not match the bank records.",
                None,
            );
            ask(run, case, "TRANSACTION_ID").await?;
            return case.save(run, false).await;
        };
        let existing: Option<String> = sqlx::query_scalar(
            "SELECT id FROM engine_cases WHERE run_id=$1 AND root_ref=$2 AND id<>$3",
        )
        .bind(run.id)
        .bind(&reference)
        .bind(&case.id)
        .fetch_optional(&run.city.pool)
        .await?;
        if let Some(existing) = existing {
            case.record["linked"] = json!([existing]);
            case.record["duplicate"] = json!(true);
            return self.finish(run, case, clock).await;
        }
        let mut trace = TraceState::default();
        trace
            .add_claim(claim, convert(&transfer)?, &convert(&source)?)
            .map_err(|_| Error::InvalidResponse)?;
        case.root = Some(reference.clone());
        case.record["source_account"] = json!(source.account_id);
        self.check_police_report(run, case, &transfer, clock)
            .await?;
        // Shared roots make the tracer attribute overlapping flows only once.
        for related in cases(run, false)
            .await?
            .into_iter()
            .filter(|row| row.id != case.id)
            .take(12)
        {
            if let Some(root) = &related.root
                && let Ok(Some((claim, transfer, source))) = checked_root(run, &related, root).await
            {
                trace
                    .add_claim(claim, convert(&transfer)?, &convert(&source)?)
                    .map_err(|_| Error::InvalidResponse)?;
            }
        }
        let mut observed = HashSet::new();
        let mut accounts = HashMap::new();
        let now = clock.at.to_rfc3339();
        for _ in 0..4 {
            let mut progress = false;
            for lookup in trace
                .snapshot(&now)
                .map_err(|_| Error::InvalidResponse)?
                .lookups
            {
                match lookup {
                    Lookup::Account { key }
                        if observed.insert(format!("account:{}", key.account)) =>
                    {
                        if let Ok(account) = run.account(&key.account).await
                            && account.bank == key.bank
                            && account.account_id == key.account
                        {
                            trace
                                .observe_account(convert(&account)?)
                                .map_err(|_| Error::InvalidResponse)?;
                            accounts.insert(key, account);
                            progress = true;
                        }
                    }
                    Lookup::History { key }
                        if observed.insert(format!("history:{}", key.account)) =>
                    {
                        if let Ok(history) = run.account_transfers(&key.account, None, None).await {
                            trace
                                .observe_history(key, convert(&history)?)
                                .map_err(|_| Error::InvalidResponse)?;
                            progress = true;
                        }
                    }
                    Lookup::Transfer { ref_id }
                        if observed.insert(format!("transfer:{ref_id}")) =>
                    {
                        if let Ok(hop) = run.transfer(&ref_id).await
                            && hop.reference == ref_id
                        {
                            trace
                                .observe_transfer(convert(&hop)?)
                                .map_err(|_| Error::InvalidResponse)?;
                            progress = true;
                        }
                    }
                    _ => (),
                }
                if observed.len() >= 24 {
                    break;
                }
            }
            if !progress || observed.len() >= 24 {
                break;
            }
        }
        let snapshot = trace.snapshot(&now).map_err(|_| Error::InvalidResponse)?;
        let report = snapshot
            .cases
            .iter()
            .find(|result| result.root == reference)
            .ok_or(Error::InvalidResponse)?;
        case.receiver = report.receiver.as_ref().map(|key| key.account.clone());
        case.record["money"] = json!(report.money);
        case.record["stolen"] = json!(report.stolen);
        case.record["cash_out"] = json!(report.cash_out);
        case.record["returned"] = json!(report.returned);
        case.record["unresolved"] = json!(report.unresolved);
        case.record["overlap"] = json!(report.overlap);
        case.record["unsure"] =
            json!(report.unresolved > 0 || report.overlap > 0 || report.truncated);
        for edge in &report.money {
            case.add_bank(&edge.from_bank);
            case.add_bank(&edge.to_bank);
        }
        case.step(
            &format!("trace:{now}"),
            &now,
            &source.bank,
            "TRACE",
            "Bank transfers checked",
            "VERIFIED",
            "The trace starts with a transfer from an account owned by the caller.",
            None,
        );
        case.cite(
            &format!("trace:{now}"),
            &[],
            &[&reference],
            (report.unresolved > 0).then_some("Some downstream money could not be attributed."),
        );
        case.save(run, false).await?;
        if let Some(receiver) = case.receiver.clone() {
            link_receiver(run, case, &receiver).await?;
        }
        for row in &report.accounts {
            let account = &row.key.account;
            let bank = &row.key.bank;
            if row.retained > 0
                && snapshot
                    .lookups
                    .iter()
                    .any(|job| matches!(job,Lookup::Watch{key} if key==&row.key))
            {
                let watch: Option<(i64,Option<String>)> = sqlx::query_as("SELECT id,summary->>'ends_at' FROM engine_actions WHERE case_id=$1
                    AND request->>'type'='WATCH_ACCOUNT' AND request->>'account_id'=$2 ORDER BY id DESC LIMIT 1")
                    .bind(&case.id).bind(account).fetch_optional(&run.city.pool).await?;
                if watch.as_ref().is_none_or(|(_, ends)| {
                    ends.as_deref()
                        .and_then(|end| parse_time(end).ok())
                        .is_some_and(|end| end <= clock.at)
                }) {
                    queue(
                        run,
                        case,
                        bank,
                        &format!("watch:{account}:{}", watch.map_or(0, |(id, _)| id)),
                        json!({"type":"WATCH_ACCOUNT","account_id":account}),
                    )
                    .await?;
                }
            }
            let Some(current) = accounts.get(&row.key) else {
                continue;
            };
            let risk = serde_json::to_value(&row.risk).map_err(|_| Error::InvalidResponse)?;
            let trace_ids = incoming(case, bank, account);
            if row.retained == 0 || trace_ids.is_empty() {
                continue;
            }
            let key = format!(
                "judge:{account}:{}:{}:{}",
                row.retained, row.risk.rapid_taka, row.risk.new_sender_count
            );
            let route = risk["route"].as_str().unwrap_or("UNCERTAIN");
            let prior = case.record["steps"]
                .as_array()
                .and_then(|steps| steps.iter().find(|step| step["key"] == key))
                .and_then(|step| step["result"].as_str())
                .map(str::to_owned);
            let (verdict, usage, reason) = if route == "UNCERTAIN" && prior.is_none() {
                if let Some(ai) = self.ai.as_deref() {
                    let mut inputs = vec![
                        ai::Evidence {
                            id: "current_trace".into(),
                            detail: json!({"retained":row.retained,"verified_incoming":trace_ids.len()}),
                        },
                        ai::Evidence {
                            id: "account_activity".into(),
                            detail: json!({"rapid_taka":row.risk.rapid_taka,"rapid_share_percent":row.risk.rapid_share_percent,
                            "prior_relationship_days":row.risk.prior_relationship_days,"prior_deal_hint":row.risk.prior_deal_hint,
                            "new_sender_count":row.risk.new_sender_count,"prior_active_months":row.risk.prior_active_months,"median_monthly_in":row.risk.median_monthly_in,
                            "account_age_days":row.risk.account_age_days,"recent_sim_change":row.risk.sim_change_minutes.is_some_and(|mins| (0..4320).contains(&mins))}),
                        },
                    ];
                    if correction_count(run, case, bank, current).await? > 0 {
                        case.step(&format!("correction:{key}"),&now,bank,"JUDGE","Earlier correction considered","CAUTION",
                            "This bank corrected an earlier decision involving the same receiver. Independent evidence is required.",None);
                        inputs.push(ai::Evidence { id:"officer_correction".into(), detail:json!({"note":"A prior decision involving this receiver was corrected by the same bank.","effect":"Require independent corroboration."}) });
                    }
                    let scope = run.id.to_string();
                    let result = ai
                        .judge(
                            BudgetScope {
                                caller: &case.customer,
                                run: &scope,
                            },
                            &Claim {
                                intent: Intent::Theft,
                                amount: case.amount_claim,
                                ..Claim::default()
                            },
                            &inputs,
                        )
                        .await;
                    let verdict = if !ai::validate_verdict(&result.value, &inputs) {
                        "UNCERTAIN"
                    } else {
                        match result.value.disposition {
                            Disposition::Honest => "HONEST",
                            Disposition::Involved
                                if !result.uncertain
                                    && result
                                        .value
                                        .evidence_ids
                                        .iter()
                                        .any(|id| id == "current_trace")
                                    && result
                                        .value
                                        .evidence_ids
                                        .iter()
                                        .any(|id| id == "account_activity")
                                    && independent_signal(row) =>
                            {
                                "INVOLVED"
                            }
                            _ => "UNCERTAIN",
                        }
                    };
                    (
                        verdict,
                        result.usage,
                        "The model weighed the verified trace and account activity; the guard still controls the request.",
                    )
                } else {
                    (
                        "UNCERTAIN",
                        None,
                        "No model verdict is available for the conflicting signals.",
                    )
                }
            } else if route == "UNCERTAIN" {
                // Reassess changed signals, never reuse a previous positive model verdict.
                (
                    "UNCERTAIN",
                    None,
                    "A previous assessment is not current authority for a new request.",
                )
            } else {
                (
                    route,
                    None,
                    match route {
                        "HONEST" => "Past activity is consistent with ordinary account use.",
                        _ => "The trace and independent account activity support involvement.",
                    },
                )
            };
            case.step(
                &key,
                &now,
                bank,
                "JUDGE",
                "Account assessed",
                verdict,
                reason,
                usage.as_ref(),
            );
            if let Some(step) = case.record["steps"]
                .as_array_mut()
                .and_then(|steps| steps.iter_mut().find(|step| step["key"] == key))
            {
                step["subject_account"] = json!(account);
            }
            let same_bank_evidence: Vec<_> = report
                .money
                .iter()
                .filter(|edge| {
                    edge.from_bank == *bank
                        && edge.to_bank == *bank
                        && edge.to.as_deref() == Some(account)
                })
                .map(|edge| edge.ref_id.as_str())
                .collect();
            case.cite(
                &key,
                &[],
                &same_bank_evidence,
                (verdict == "UNCERTAIN")
                    .then_some("The available activity does not establish involvement."),
            );
            if verdict == "UNCERTAIN" {
                case.record["unsure"] = json!(true);
            }
            if verdict == "INVOLVED" && !report.truncated {
                self.plan_freeze(
                    run,
                    case,
                    current,
                    i64::try_from(row.retained).unwrap_or(i64::MAX),
                    &trace_ids,
                    clock,
                )
                .await?;
            }
        }
        self.confirm(run, case, clock).await?;
        case.save(run, false).await
    }

    async fn check_police_report(
        &self,
        run: &CityRun,
        case: &mut Case,
        transfer: &crate::city::Transfer,
        clock: &Clock,
    ) -> Result<(), Error> {
        let Some(ai) = self.ai.as_deref() else {
            return Ok(());
        };
        let entry = case.evidence.iter_mut().find(|entry| {
            entry.message == case.message
                && entry.info == "POLICE_REPORT"
                && entry.checked_file.is_none()
        });
        let Some(entry) = entry else {
            return Ok(());
        };
        let Some(file) = entry.files.first().filter(|file| file.starts_with("F-")) else {
            entry.checked_file = Some(false);
            return Ok(());
        };
        let pdf = run.file(file).await?;
        let scope = run.id.to_string();
        let read = ai
            .read(
                BudgetScope {
                    caller: &case.customer,
                    run: &scope,
                },
                "Read the attached report.",
                Some(&pdf),
            )
            .await;
        let claim = read.value;
        let matched = claim.transfer_id.as_deref() == Some(&transfer.reference)
            && claim.amount.is_none_or(|amount| amount == transfer.amount);
        entry.checked_file = Some(matched);
        let key = format!("file:{}", entry.id);
        case.step(
            &key,
            &clock.at.to_rfc3339(),
            &case.bank.clone(),
            "VERIFY",
            "Caller file compared with bank records",
            if matched { "MATCHED" } else { "HELD" },
            if matched {
                "The file identifies the verified transfer."
            } else {
                "The file did not substantiate the verified transfer."
            },
            read.usage.as_ref(),
        );
        case.save(run, true).await
    }

    pub(super) async fn finish(
        &self,
        run: &CityRun,
        case: &mut Case,
        clock: &Clock,
    ) -> Result<(), Error> {
        if case.closed || clock.ended() {
            return Ok(());
        }
        let stolen = case.record["stolen"].as_i64().unwrap_or_default();
        let frozen = case.record["frozen"].as_i64().unwrap_or_default();
        let outcome = if case.record["duplicate"] == true {
            Outcome::Duplicate
        } else if case.intent == Intent::ReleaseRequest {
            if case.record["release_accepted"] == true {
                Outcome::Released
            } else {
                Outcome::ReleaseRefused
            }
        } else if case.root.is_none() {
            Outcome::Rejected
        } else if stolen > 0 && frozen >= stolen {
            Outcome::Recovered
        } else if frozen > 0 {
            Outcome::Partial
        } else {
            Outcome::Lost
        };
        let saved: Option<Value> =
            sqlx::query_scalar("SELECT request FROM engine_closures WHERE case_id=$1")
                .bind(&case.id)
                .fetch_optional(&run.city.pool)
                .await?;
        let request = if let Some(saved) = saved {
            saved
        } else {
            let mut reply = ai::caller_receipt(case.language);
            let bank_report = match outcome {
                Outcome::Recovered => {
                    "The bank confirmed a permanent freeze for the full traced loss."
                }
                Outcome::Partial => {
                    "The bank confirmed a permanent freeze for part of the traced loss."
                }
                Outcome::Lost => "No eligible permanent freeze was confirmed by closing time.",
                Outcome::Released => "The bank confirmed the release.",
                Outcome::ReleaseRefused => "The evidence did not justify a release.",
                Outcome::Duplicate => "Another case covers this verified transfer.",
                Outcome::Rejected => "The report could not be verified as a theft.",
            };
            let mut report = bank_report.to_owned();
            if let Some(ai) = self.ai.as_deref().filter(|_| !clock.closing()) {
                let scope = run.id.to_string();
                let budget = BudgetScope {
                    caller: &case.customer,
                    run: &scope,
                };
                let owner_verified = case.root.is_some() || matches!(outcome, Outcome::Released);
                let facts = json!({"status":outcome,"summary":bank_report});
                let (owner, bank) = tokio::join!(
                    ai.write(
                        budget,
                        if owner_verified {
                            ai::CallerAccess::OwnerVerified
                        } else {
                            ai::CallerAccess::NonOwner
                        },
                        case.language,
                        &facts
                    ),
                    ai.write_bank(budget, Language::En, &facts)
                );
                if !owner.uncertain {
                    reply = owner.value;
                }
                if !bank.uncertain {
                    report = bank.value;
                }
                case.step(
                    "caller-draft",
                    &clock.at.to_rfc3339(),
                    &case.bank.clone(),
                    "WRITE",
                    "Caller explanation prepared",
                    "DRAFTED",
                    "Only approved facts were considered.",
                    owner.usage.as_ref(),
                );
                case.step(
                    "bank-draft",
                    &clock.at.to_rfc3339(),
                    &case.bank.clone(),
                    "WRITE",
                    "Bank explanation prepared",
                    "DRAFTED",
                    "Only approved facts were considered.",
                    bank.usage.as_ref(),
                );
            }
            let body = json!({"outcome":outcome,"reply":reply,"report":report,"evidence":case.root.iter().collect::<Vec<_>>()});
            let mut tx = run.city.pool.begin().await?;
            case.store(run.id, true, &mut tx).await?;
            sqlx::query("INSERT INTO engine_closures(case_id,request) VALUES($1,$2)")
                .bind(&case.id)
                .bind(&body)
                .execute(&mut *tx)
                .await?;
            tx.commit().await?;
            body
        };
        let outcome: Outcome =
            serde_json::from_value(request["outcome"].clone()).map_err(|_| Error::Storage)?;
        let evidence: Vec<_> = request["evidence"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        let body = CloseCase {
            outcome,
            message_to_caller: string(&request, "reply")?,
            report_to_bank: string(&request, "report")?,
            evidence: &evidence,
        };
        let intent = format!("close:{}", case.opened_n);
        if clock.ended_before_write(run).await? {
            return Ok(());
        }
        match run.close_case(&intent, &case.city_case, &body).await {
            Ok(ack) if ack.case_id == case.city_case => (),
            Err(
                Error::Ambiguous
                | Error::Rejected {
                    code: ErrorCode::CaseClosed,
                    ..
                },
            ) => {
                if !run.run_state().await?.cases.iter().any(|row| {
                    row.case_id == case.city_case
                        && row.closed_at.is_some()
                        && row
                            .outcome
                            .is_some_and(|actual| json!(actual) == request["outcome"])
                }) {
                    return Ok(());
                }
            }
            Ok(_) => return Err(Error::InvalidResponse),
            Err(
                Error::Rejected {
                    code: ErrorCode::RunFinished,
                    ..
                }
                | Error::InProgress,
            ) => return Ok(()),
            Err(e) => return Err(e),
        }
        case.closed = true;
        case.record["status"] = json!("CLOSED");
        case.record["outcome"] = request["outcome"].clone();
        case.record["urgent"] = json!(false);
        case.step(
            "close",
            &clock.at.to_rfc3339(),
            &case.bank.clone(),
            "CLOSE",
            "City closed the case",
            string(&request, "outcome")?,
            body.report_to_bank,
            None,
        );
        case.save(run, false).await
    }

    async fn release(&self, run: &CityRun, case: &mut Case, clock: &Clock) -> Result<(), Error> {
        if case.record["release_accepted"] == true {
            return self.finish(run, case, clock).await;
        }
        let origin: Value =
            sqlx::query_scalar("SELECT payload FROM city_events WHERE run_id=$1 AND n=$2")
                .bind(run.id)
                .bind(case.opened_n)
                .fetch_one(&run.city.pool)
                .await?;
        let Some(account_id) = case.release_account.as_deref().or_else(|| {
            (case.source_accounts.len() == 1).then(|| case.source_accounts[0].as_str())
        }) else {
            return case.save(run, false).await;
        };
        let account = run.account(account_id).await?;
        let AccountView::Full { freezes, .. } = &account.view else {
            return case.save(run, false).await;
        };
        let Some(candidate) =
            assistance::release_target(origin["text"].as_str().unwrap_or_default(), freezes)
        else {
            return case.save(run, false).await;
        };
        let freeze = run.freeze(&candidate.freeze_id).await?;
        if freeze.freeze_id != candidate.freeze_id
            || freeze.account_id != account.account_id
            || freeze.amount != candidate.amount
            || freeze.status != candidate.status
            || freeze.kind != candidate.kind
            || freeze.basis != candidate.basis
        {
            return case.save(run, false).await;
        }
        let action_results:Vec<(String,Value)>=sqlx::query_as("SELECT a.request->>'type',e.payload->'result' FROM engine_actions a
            JOIN city_events e ON e.payload->>'action_id'=a.city_action WHERE a.case_id=$1 AND e.run_id=$2 AND e.kind='ACTION_RESULT'
            AND a.request->>'account_id'=$3 AND e.processed_at IS NOT NULL ORDER BY e.n")
            .bind(&case.id).bind(run.id).bind(&account.account_id).fetch_all(&run.city.pool).await?;
        let code = action_results
            .iter()
            .find(|(kind, _)| kind == "SEND_CODE")
            .and_then(|(_, result)| result["code"].as_str());
        let response = |kind: &str| {
            case.evidence
                .iter()
                .rev()
                .find(|item| item.info == kind && item.message == case.message)
                .map(|item| item.id.as_str())
        };
        let answers: Vec<(String, String)> = sqlx::query_as(
            "SELECT COALESCE(payload->'result'->>'evidence_id',payload->>'evidence_id'),
            COALESCE(payload->'result'->>'text',payload->>'text') FROM city_events WHERE run_id=$1
            AND COALESCE(payload->'result'->>'evidence_id',payload->>'evidence_id') IN ($2,$3)",
        )
        .bind(run.id)
        .bind(response("ONE_TIME_CODE"))
        .bind(response("RECENT_ACTIVITY"))
        .fetch_all(&run.city.pool)
        .await?;
        let answer = |kind: &str| {
            answers
                .iter()
                .find(|(id, _)| Some(id.as_str()) == response(kind))
                .map(|(_, text)| text.as_str())
        };
        let history = if answer("RECENT_ACTIVITY").is_some() {
            Some(
                run.account_transfers(&account.account_id, None, None)
                    .await?,
            )
        } else {
            None
        };
        let rules = self.policies.at(run, &account.bank, clock.at).await?;
        let related = release_source(run, &freeze.freeze_id, &account).await?;
        let evidence = related.as_ref().map_or_else(Vec::new, |row| {
            incoming(row, &account.bank, &account.account_id)
        });
        let verified_error = related
            .as_ref()
            .is_some_and(|row| release_verified_error(row, &account));
        let rule = rules
            .release
            .filter(|rule| !rules.blocked && rule.rule.conditions.is_empty());
        let proof = if let Some(rule) = &rule {
            Some(
                proof_for(
                    run,
                    case,
                    &account,
                    &evidence,
                    freeze.amount,
                    &rule.rule.evidence,
                )
                .await?,
            )
        } else {
            None
        };
        let decision = assistance::release_decision(assistance::ReleaseInput {
            customer_id: &case.customer,
            account: &account,
            freeze: &freeze,
            now: clock.at,
            code_sent: code.is_some(),
            code_matches: code
                .zip(answer("ONE_TIME_CODE"))
                .is_some_and(|(a, b)| a == b.trim()),
            recent_answer: answer("RECENT_ACTIVITY"),
            history: history.as_ref(),
            correction_supports_release: verified_error,
            bank_permits_release: proof.as_ref().is_some_and(|proof| proof.missing.is_empty()),
        });
        let bank = account.bank.as_str();
        let (result, reason) = match decision {
            assistance::ReleaseDecision::SendCode => {
                queue(
                    run,
                    case,
                    bank,
                    &format!("code:{}", account.account_id),
                    json!({"type":"SEND_CODE","account_id":account.account_id}),
                )
                .await?;
                (
                    "VERIFY",
                    "Verification is required before considering a release.",
                )
            }
            assistance::ReleaseDecision::AskCode if response("ONE_TIME_CODE").is_some() => {
                ("HELD", "The challenge answer could not be verified.")
            }
            assistance::ReleaseDecision::AskCode => {
                ask(run, case, "ONE_TIME_CODE").await?;
                ("VERIFY", "Waiting for the verification answer.")
            }
            assistance::ReleaseDecision::AskRecentActivity => {
                ask(run, case, "RECENT_ACTIVITY").await?;
                ("VERIFY", "Waiting for independent verification.")
            }
            assistance::ReleaseDecision::Release => {
                if let (Some(rule), Some(proof)) = (rule, proof) {
                    queue(run,case,bank,&format!("release:{}",freeze.freeze_id),json!({"type":"RELEASE_FREEZE","account_id":account.account_id,
                        "freeze_id":freeze.freeze_id,"amount":freeze.amount,"basis":rule.basis,"evidence":proof.ids,
                        "reason":"Verified records show that the account was not involved."})).await?;
                }
                (
                    "QUEUED",
                    "Verified records and bank rules support the request.",
                )
            }
            assistance::ReleaseDecision::Refuse => (
                "HELD",
                "Ownership, bank authority or evidence for releasing the freeze was insufficient.",
            ),
        };
        case.add_bank(bank);
        case.step(
            &format!("release:{result}"),
            &clock.at.to_rfc3339(),
            bank,
            "RELEASE",
            "Release request checked",
            result,
            reason,
            None,
        );
        case.save(run, false).await
    }
}

pub(super) async fn release_source(
    run: &CityRun,
    id: &str,
    account: &Account,
) -> Result<Option<Case>, Error> {
    Ok(cases(run, false).await?.into_iter().find(|row| {
        row.record["freezes"].as_array().is_some_and(|items| {
            items.iter().any(|item| {
                item["id"] == id
                    && item["account"] == account.account_id
                    && item["bank"] == account.bank
            })
        })
    }))
}

pub(super) fn release_verified_error(case: &Case, account: &Account) -> bool {
    case.record["steps"]
        .as_array()
        .into_iter()
        .flatten()
        .rev()
        .find(|step| {
            step["kind"] == "JUDGE"
                && step["bank"] == account.bank
                && step["subject_account"] == account.account_id
                && matches!(
                    step["result"].as_str(),
                    Some("HONEST" | "INVOLVED" | "UNCERTAIN")
                )
        })
        .is_some_and(|step| step["result"] == "HONEST")
}

async fn checked_root(
    run: &CityRun,
    case: &Case,
    reference: &str,
) -> Result<Option<(trace::Claim, crate::city::Transfer, Account)>, Error> {
    let transfer = run.transfer(reference).await?;
    if transfer.reference != reference
        || transfer.amount <= 0
        || !case.source_accounts.contains(&transfer.from_account)
        || case
            .amount_claim
            .is_some_and(|amount| amount != transfer.amount)
        || case
            .claim_recipient
            .as_ref()
            .is_some_and(|to| to != &transfer.to_account)
        || case
            .claim_time
            .as_deref()
            .and_then(|time| parse_time(time).ok())
            .is_some_and(|time| parse_time(&transfer.at).ok() != Some(time))
    {
        return Ok(None);
    }
    let source = run.account(&transfer.from_account).await?;
    if source.bank != transfer.from_bank
        || source.account_id != transfer.from_account
        || !matches!(&source.view,AccountView::Full{customer_id,..} if customer_id==&case.customer)
    {
        return Ok(None);
    }
    let claim = trace::Claim {
        ref_id: reference.into(),
        customer_id: case.customer.clone(),
        from: AccountKey {
            bank: transfer.from_bank.clone(),
            account: transfer.from_account.clone(),
        },
        to: None,
        amount: case.amount_claim.map(|amount| amount as u64),
    };
    Ok(Some((claim, transfer, source)))
}

async fn reconcile_case(
    run: &CityRun,
    n: i64,
    message: &str,
    target: Option<&str>,
) -> Result<String, Error> {
    let intent = format!("message:{n}:case");
    let result = if let Some(target) = target {
        run.add_message(&intent, target, message).await
    } else {
        run.open_case(&intent, &[message]).await
    };
    match result {
        Ok(result) => Ok(result.case_id),
        Err(
            Error::Ambiguous
            | Error::Rejected {
                code: ErrorCode::MessageInCase,
                ..
            },
        ) => run
            .run_state()
            .await?
            .cases
            .into_iter()
            .find(|row| {
                row.message_ids.iter().any(|id| id == message)
                    && target.is_none_or(|want| want == row.case_id)
            })
            .map(|row| row.case_id)
            .ok_or(Error::Ambiguous),
        Err(error) => Err(error),
    }
}

async fn persist_reply(
    run: &CityRun,
    n: i64,
    reply: &str,
    read: Option<&ai::Usage>,
    write: Option<&ai::Usage>,
) -> Result<(), Error> {
    let cost = read
        .map_or(0, |usage| usage.cost_microusd)
        .saturating_add(write.map_or(0, |usage| usage.cost_microusd));
    sqlx::query("INSERT INTO engine_replies(run_id,n,reply,cost_microusd) VALUES($1,$2,$3,$4) ON CONFLICT DO NOTHING")
        .bind(run.id).bind(n).bind(reply).bind(i64::try_from(cost).unwrap_or(i64::MAX)).execute(&run.city.pool).await?;
    Ok(())
}

async fn send_reply(
    run: &CityRun,
    n: i64,
    id: &str,
    reply: &str,
    clock: &Clock,
) -> Result<(), Error> {
    if clock.ended_before_write(run).await? {
        return Ok(());
    }
    match run.reply(&format!("reply:{n}"), id, reply).await {
        Ok(_)
        | Err(Error::Rejected {
            code: ErrorCode::RunFinished,
            ..
        }) => Ok(()),
        Err(Error::Ambiguous) => {
            sqlx::query(
                "UPDATE engine_replies SET delivery_uncertain=true WHERE run_id=$1 AND n=$2",
            )
            .bind(run.id)
            .bind(n)
            .execute(&run.city.pool)
            .await?;
            Ok(())
        }
        Err(error) => Err(error),
    }
}

async fn link_receiver(run: &CityRun, case: &mut Case, receiver: &str) -> Result<(), Error> {
    let linked: Vec<Value> = sqlx::query_scalar(
        "SELECT state FROM engine_cases WHERE run_id=$1 AND receiver=$2 AND id<>$3 ORDER BY id",
    )
    .bind(run.id)
    .bind(receiver)
    .bind(&case.id)
    .fetch_all(&run.city.pool)
    .await?;
    let mut ids = Vec::new();
    for value in linked {
        let mut other = Case::decode(value)?;
        if let Some(links) = other.record["linked"].as_array_mut()
            && !links.iter().any(|id| id == &case.id)
        {
            links.push(json!(case.id));
            other.save(run, false).await?;
        }
        ids.push(other.id);
    }
    case.record["linked"] = json!(ids);
    Ok(())
}

async fn correction_count(
    run: &CityRun,
    case: &Case,
    bank: &str,
    account: &Account,
) -> Result<i64, Error> {
    if case.receiver.as_deref() != Some(&account.account_id) {
        return Ok(0);
    }
    Ok(sqlx::query_scalar(
        "SELECT count(*) FROM corrections x JOIN engine_cases c ON c.id=x.case_id
        WHERE x.bank=$1 AND c.receiver=$2 AND c.id<>$3",
    )
    .bind(bank)
    .bind(&account.account_id)
    .bind(&case.id)
    .fetch_one(&run.city.pool)
    .await?)
}

fn independent_signal(row: &trace::AccountTrace) -> bool {
    let risk = &row.risk;
    !risk.prior_deal_hint
        && (risk.new_sender_count >= 2
            || risk.rapid_share_percent >= 50
            || risk
                .sim_change_minutes
                .is_some_and(|mins| (0..4320).contains(&mins)))
}

fn convert<T: DeserializeOwned>(value: &impl Serialize) -> Result<T, Error> {
    serde_json::to_value(value)
        .and_then(serde_json::from_value)
        .map_err(|_| Error::InvalidResponse)
}

fn language(text: &str) -> Language {
    if text.chars().any(|c| ('\u{0980}'..='\u{09ff}').contains(&c)) {
        Language::Bn
    } else {
        Language::En
    }
}

fn explicit_theft(text: &str) -> bool {
    let text = text.trim().to_ascii_lowercase();
    [
        "i did not authorize",
        "i didn't authorize",
        "i did not make this transfer",
        "i never made this transfer",
    ]
    .iter()
    .any(|phrase| text.starts_with(phrase))
}

fn known_account(token: &str) -> bool {
    token.split_once('-').is_some_and(|(prefix, suffix)| {
        matches!(prefix, "BC" | "DW" | "NB" | "OH" | "SK")
            && !suffix.is_empty()
            && suffix.len() <= 64
            && suffix
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    })
}
