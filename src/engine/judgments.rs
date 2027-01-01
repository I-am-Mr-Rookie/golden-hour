use super::{Case, Engine};
use crate::{
    ai::{
        AiResult, BudgetScope, Claim, Disposition, Evidence, JUDGE_INVALID_CITATIONS,
        JUDGE_VALIDATED, Verdict,
    },
    city::{Account, CityRun, Error},
    runtime::Clock,
};
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::sync::Semaphore;

pub(super) struct Jobs(Arc<Semaphore>);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Judge {
    Legacy,
    Decision,
    Sol,
    Fallback,
}

pub(super) fn completed<'a>(case: &'a Case, key: &str) -> Option<&'a Value> {
    case.record["steps"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|step| step["key"].as_str().and_then(|s| s.strip_prefix("model:")) == Some(key))
        .map(|step| &step["model_decision"])
}

pub(super) fn uncertainty(result: Option<&Value>) -> Option<&str> {
    let result = result?;
    result["uncertainty"]
        .as_str()
        .or(match result["validation"].as_str() {
            Some("WITHHELD_UNCERTAIN") => Some("The judgment did not establish a sure finding."),
            _ => None,
        })
}

pub(super) fn validated(result: Option<&Value>, verdict: &str) -> bool {
    result.is_some_and(|data| data["validation"] == "VALIDATED" && data["verdict"] == verdict)
}

impl Default for Jobs {
    fn default() -> Self {
        Self(Arc::new(Semaphore::new(8)))
    }
}

impl Engine {
    pub(super) async fn start_judgment(
        &self,
        run: &CityRun,
        case: &Case,
        account: &Account,
        (key, judge): (&str, Judge),
        (claim, inputs): (Claim, Vec<Evidence>),
        clock: &Clock,
    ) -> Result<(), Error> {
        let Some(ai) = self.ai.clone().filter(|ai| {
            !clock.closing()
                && !super::fraud::permanent_active(case, account)
                && (judge != Judge::Decision || ai.decision_enabled())
        }) else {
            return Ok(());
        };
        let Ok(slot) = self.judgments.0.clone().try_acquire_owned() else {
            return Ok(());
        };
        let requested = clock.at.to_rfc3339();
        let pool = &run.city.pool;
        let inserted = sqlx::query(
            "INSERT INTO engine_judgments (case_id,evidence_key,bank,requested_at)
             SELECT $1,$2,$3,$4 WHERE (SELECT count(*) FROM engine_judgments
               WHERE case_id=$1 AND result IS NULL AND started_at>clock_timestamp()-interval '2 minutes')<2
             ON CONFLICT DO NOTHING",
        )
        .bind(&case.id)
        .bind(key)
        .bind(&account.bank)
        .bind(&requested)
        .execute(pool)
        .await?;
        if inserted.rows_affected() == 0 {
            return Ok(());
        }

        // Claim the digest before paying. A crash may lose a verdict, but cannot rerun the same charge.
        let (pool, case_id, key) = (pool.clone(), case.id.clone(), key.to_owned());
        let caller = case.customer.clone();
        let scope = run.id.to_string();
        let summary = inputs
            .iter()
            .find(|item| item.id == "account_activity")
            .map(|item| {
                format!(
                    "Account {}. {}",
                    account.account_id,
                    activity_summary(&item.detail)
                )
            });
        tokio::spawn(async move {
            let _slot = slot;
            let scope = BudgetScope {
                caller: &caller,
                run: &scope,
            };
            let result = match judge {
                Judge::Decision => ai.decision_judge(scope, &claim, &inputs).await,
                Judge::Legacy | Judge::Sol | Judge::Fallback => {
                    Some(ai.judge_sol(scope, &claim, &inputs).await)
                }
            };
            let mut data = result.map_or_else(
                || {
                    json!({"validation":"WITHHELD_UNAVAILABLE","outcome":"WITHHELD_UNAVAILABLE",
                    "reason":"Decision model is not configured."})
                },
                |result| model_data(result, judge),
            );
            explain_model(&mut data, summary.as_deref());
            let fallback_key = key
                .strip_prefix("decision:")
                .filter(|_| data["provider_unavailable"] == true)
                .map(|digest| format!("sol:{digest}"));
            if let Some(fallback_key) = fallback_key {
                // Publish the failure and claim the fallback atomically; never bill this digest twice.
                let reserved = sqlx::query(
                    "WITH saved AS (UPDATE engine_judgments SET result=$3
                        WHERE case_id=$1 AND evidence_key=$2 RETURNING case_id,bank,requested_at)
                     INSERT INTO engine_judgments(case_id,evidence_key,bank,requested_at)
                     SELECT case_id,$4,bank,requested_at FROM saved ON CONFLICT DO NOTHING",
                )
                .bind(&case_id)
                .bind(&key)
                .bind(data)
                .bind(&fallback_key)
                .execute(&pool)
                .await;
                match reserved {
                    Ok(reserved) if reserved.rows_affected() == 1 => {
                        let result = ai.judge_sol(scope, &claim, &inputs).await;
                        let mut data = model_data(result, Judge::Fallback);
                        explain_model(&mut data, summary.as_deref());
                        persist(&pool, &case_id, &fallback_key, data).await;
                    }
                    Ok(_) => {}
                    Err(_) => eprintln!("Could not claim sanitized judge fallback"),
                }
            } else {
                persist(&pool, &case_id, &key, data).await;
            }
        });
        Ok(())
    }

    pub(super) async fn collect_judgments(
        &self,
        run: &CityRun,
        case: &mut Case,
        clock: &Clock,
    ) -> Result<(), Error> {
        let results: Vec<(String, String, String, Option<Value>)> = sqlx::query_as(
            "SELECT evidence_key,bank,requested_at,result FROM engine_judgments WHERE case_id=$1
             AND (result IS NOT NULL OR started_at <= clock_timestamp()-interval '2 minutes')
             ORDER BY started_at,evidence_key",
        )
        .bind(&case.id)
        .fetch_all(&run.city.pool)
        .await?;
        for (key, bank, requested_at, result) in results {
            let audit_key = format!("model:{key}");
            if case.record["steps"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|step| step["key"] == audit_key)
            {
                continue;
            }
            let mut result = result.unwrap_or_else(|| json!({
                "validation":"WITHHELD_INTERRUPTED","outcome":"WITHHELD_INTERRUPTED",
                "reason":"The judge result was interrupted or could not be stored; unchanged evidence will not be billed again."
            }));
            let at = clock.at.to_rfc3339();
            let cost = result["usage"]["cost_microusd"]
                .as_i64()
                .unwrap_or_default() as f64
                / 1_000_000.0;
            let outcome = result["outcome"].as_str().ok_or(Error::Storage)?;
            let reason = result["reason"].as_str().ok_or(Error::Storage)?;
            case.step(
                &audit_key,
                &at,
                &bank,
                "JUDGE",
                "Model judgment received",
                outcome,
                reason,
                None,
            );
            let citations: Vec<_> = result["citations"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .filter(|id| matches!(*id, "account_activity" | "current_trace"))
                .collect();
            case.cite(&audit_key, &[], &citations, uncertainty(Some(&result)));
            let usage = result["usage"].take();
            result["evidence_hash"] = json!(key.rsplit(':').next());
            result["requested_at"] = json!(requested_at);
            result["observed_at"] = json!(at);
            if let Some(step) = case.record["steps"]
                .as_array_mut()
                .and_then(|steps| steps.last_mut())
            {
                for key in [
                    "model",
                    "input_tokens",
                    "output_tokens",
                    "cached_tokens",
                    "estimated",
                ] {
                    step[key] = usage[key].clone();
                }
                step["cost_usd"] = json!(cost);
                step["usage"] = usage;
                step["model_decision"] = result;
            }
            case.record["llm_cost_usd"] =
                json!(case.record["llm_cost_usd"].as_f64().unwrap_or_default() + cost);
        }
        Ok(())
    }
}

async fn persist(pool: &sqlx::PgPool, case: &str, key: &str, data: Value) {
    if sqlx::query("UPDATE engine_judgments SET result=$3 WHERE case_id=$1 AND evidence_key=$2")
        .bind(case)
        .bind(key)
        .bind(data)
        .execute(pool)
        .await
        .is_err()
    {
        eprintln!("Could not persist sanitized judge result");
    }
}

pub(super) fn activity_summary(activity: &Value) -> String {
    let count = |key: &str| activity[key].as_u64();
    let mut parts = Vec::new();
    if let Some(share) = count("rapid_share_percent") {
        parts.push(format!("Rapid onward share: {share}%."));
    }
    if let Some(senders) = count("new_sender_count") {
        parts.push(format!("Verified first-time senders: {senders}."));
    }
    if let Some(sources) = count("linked_verified_source_accounts").filter(|count| *count > 1) {
        parts.push(format!("Independent verified source accounts: {sources}."));
    }
    if activity["dormant_outlier"] == true {
        parts.push("A new credit exceeded both normal ranges after a dormant period.".into());
    }
    if activity["upstream_involved_source"] == true {
        parts.push(super::fraud::UPSTREAM_REASON.into());
    }
    if let Some(pairs) = activity["repeated_pass_through"]
        .as_array()
        .filter(|pairs| pairs.len() >= 2)
    {
        parts.push(format!("Earlier pass-through pairs: {}.", pairs.len()));
    }
    if let Some(days) = count("prior_relationship_days").filter(|days| *days > 0) {
        parts.push(format!("Counter-signal: earlier dealings on {days} days."));
    } else if activity["prior_deal_hint"] == true {
        parts.push("Counter-signal: the bank reported prior dealings.".into());
    }
    parts.join(" ")
}

fn explain_model(data: &mut Value, summary: Option<&str>) {
    let block = match data["validation"].as_str() {
        Some("WITHHELD_UNCERTAIN") => "The judgment did not establish a sure finding.",
        Some("WITHHELD_INVALID_CITATIONS") => {
            "The judgment supplied invalid or duplicate evidence citations."
        }
        Some("WITHHELD_MISSING_BANK_CITATIONS") => {
            "The judgment did not cite enough current bank records."
        }
        Some("WITHHELD_NOT_SOL") => "The second opinion was not returned by Sol.",
        Some("WITHHELD_UNAVAILABLE") => "No usable model response was received.",
        _ => "",
    };
    let reason = data["reason"].as_str().unwrap_or_default();
    let notes = summary.unwrap_or_default();
    data["reason"] = json!(format!("{reason} {block} {notes}").trim());
}

fn model_data(result: AiResult<Verdict>, judge: Judge) -> Value {
    let verdict = &result.value;
    let bank_citations = ["current_trace", "account_activity"]
        .iter()
        .filter(|id| verdict.evidence_ids.iter().any(|cited| cited == **id))
        .count();
    let cites_bank = match judge {
        Judge::Legacy => bank_citations == 2,
        Judge::Decision | Judge::Sol | Judge::Fallback => bank_citations >= 1,
    };
    let has_verdict = matches!(result.reason, JUDGE_VALIDATED | JUDGE_INVALID_CITATIONS);
    let verified_sol = result.usage.as_ref().is_some_and(|usage| {
        usage.provider == "openai"
            && !usage.routed_down
            && (usage.model == "gpt-6.2-sol" || usage.model.starts_with("gpt-6.2-sol-"))
    });
    let answered = result.reason == JUDGE_VALIDATED;
    let decision_unsure = judge == Judge::Decision && result.reason == crate::ai::DECISION_UNSURE;
    let provider_unavailable = judge == Judge::Decision && !answered && !decision_unsure;
    let decision = if result.reason == JUDGE_INVALID_CITATIONS {
        "WITHHELD_INVALID_CITATIONS"
    } else if decision_unsure {
        "WITHHELD_UNCERTAIN"
    } else if !has_verdict {
        "WITHHELD_UNAVAILABLE"
    } else if result.uncertain {
        "WITHHELD_UNCERTAIN"
    } else if !cites_bank {
        "WITHHELD_MISSING_BANK_CITATIONS"
    } else if judge == Judge::Sol && verdict.disposition == Disposition::Involved && !verified_sol {
        "WITHHELD_NOT_SOL"
    } else {
        "VALIDATED"
    };
    let outcome = if decision == "VALIDATED" {
        match verdict.disposition {
            Disposition::Honest => "HONEST",
            Disposition::Involved => "INVOLVED",
            Disposition::Unclear => "UNCLEAR",
        }
    } else {
        decision
    };
    json!({"verdict":has_verdict.then_some(verdict.disposition),
        "confidence":has_verdict.then_some(verdict.confidence),
        "citations":verdict.evidence_ids,"reason":if decision == "WITHHELD_NOT_SOL" {
            "The second opinion did not come from Sol; no permanent action is authorized."
        } else if result.reason == JUDGE_VALIDATED { verdict.reason.as_str() } else { result.reason },
        "uncertainty":verdict.uncertainty,"validation":decision,"outcome":outcome,"usage":result.usage,
        "answered":answered && verdict.disposition != Disposition::Honest,
        "sol_asked":judge == Judge::Sol && verified_sol && answered
            && (verdict.disposition == Disposition::Unclear || verdict.disposition == Disposition::Involved && cites_bank),
        "provider_unavailable":provider_unavailable})
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        ai::AiClient,
        city::{AccountView, CityClient, Freeze},
        intake::Source,
        runtime::parse_time,
    };
    use axum::{Json, Router, routing::post};
    use serde_json::Value;
    use sqlx::PgPool;
    use std::{
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
        time::Duration,
    };
    use tokio::sync::Semaphore;

    #[test]
    fn decision_citing_only_the_caller_claim_is_withheld() {
        let data = model_data(
            AiResult {
                value: Verdict {
                    disposition: Disposition::Involved,
                    confidence: 0.95,
                    evidence_ids: vec!["caller_claim".into()],
                    reason: "Synthetic claim.".into(),
                    uncertainty: None,
                },
                reason: JUDGE_VALIDATED,
                uncertain: false,
                usage: None,
            },
            Judge::Decision,
        );
        assert_eq!(data["validation"], "WITHHELD_MISSING_BANK_CITATIONS");
        assert!(!validated(Some(&data), "involved"));
        assert_eq!(data["provider_unavailable"], false);
    }

    #[test]
    fn single_valid_citation_supports_decision_promotion_and_sol_honest_veto() {
        let result = |provider, model: &str, disposition, reason| AiResult {
            value: Verdict {
                disposition,
                confidence: 0.95,
                evidence_ids: vec!["account_activity".into()],
                reason: "Verified current records.".into(),
                uncertainty: None,
            },
            reason,
            uncertain: reason != JUDGE_VALIDATED,
            usage: Some(crate::ai::Usage {
                provider,
                model: model.into(),
                fallback_cause: None,
                input_tokens: 100,
                output_tokens: 10,
                cached_tokens: 0,
                cost_microusd: 1,
                inference_ms: 1,
                estimated: false,
                routed_down: false,
            }),
        };
        let decision = model_data(
            result(
                "openrouter",
                "google/gemini-decision-2",
                Disposition::Involved,
                JUDGE_VALIDATED,
            ),
            Judge::Decision,
        );
        assert!(validated(Some(&decision), "involved"));
        for reason in [JUDGE_VALIDATED, JUDGE_INVALID_CITATIONS] {
            let sol = model_data(
                result("openai", "gpt-6.2-sol", Disposition::Honest, reason),
                Judge::Sol,
            );
            assert_eq!(validated(Some(&sol), "honest"), reason == JUDGE_VALIDATED);
            assert_eq!(sol["sol_asked"], false);
        }
    }

    #[ignore = "requires disposable PostgreSQL"]
    #[sqlx::test(migrations = "./migrations")]
    async fn judgment_does_not_wait_and_new_evidence_gets_its_own_audit(pool: PgPool) {
        let gate = Arc::new(Semaphore::new(0));
        let calls = Arc::new(AtomicUsize::new(0));
        let (provider_gate, provider_calls) = (gate.clone(), calls.clone());
        let decision_calls = Arc::new(AtomicUsize::new(0));
        let app = Router::new()
            .route("/api/v1/decisions", post(move || {
                let n = decision_calls.fetch_add(1, Ordering::SeqCst);
                async move {
                    match n {
                        0 => (axum::http::StatusCode::UNAUTHORIZED, ""),
                        1 => (axum::http::StatusCode::OK, "{bad json"),
                        _ => (axum::http::StatusCode::OK, r#"{"usage":null}"#),
                    }
                }
            }))
            .route("/v1/responses", post(move |Json(body): Json<Value>| {
            let gate = provider_gate.clone();
            let calls = provider_calls.clone();
            async move {
                let n = calls.fetch_add(1, Ordering::SeqCst);
                let text = body.to_string();
                assert!(text.contains("synthetic-private-claim"));
                gate.acquire().await.unwrap().forget();
                if text.contains("synthetic-force-sol-error") {
                    return (axum::http::StatusCode::SERVICE_UNAVAILABLE, Json(Value::Null));
                }
                let answer = if n == 0 { json!({"disposition":"unclear","confidence":0.55,"evidence_ids":["current_trace"],
                    "reason_code":"insufficient_evidence","uncertainty_code":"weak_signal"}) }
                else { json!({"disposition":"involved","confidence":0.95,"evidence_ids":["current_trace","account_activity"],
                    "reason_code":"trace_and_independent_signals","uncertainty_code":null}) };
                (axum::http::StatusCode::OK, Json(json!({"status":"completed","usage":{"input_tokens":100,"output_tokens":10},
                    "output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":answer.to_string()}]}]})))
            }
        }));
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", socket.local_addr().unwrap());
        let provider = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
        let ai = AiClient::synthetic(
            pool.clone(),
            format!("{url}/v1/responses").parse().unwrap(),
            reqwest::header::HeaderValue::from_static("Bearer synthetic"),
            None,
        );
        let engine = Engine::new(pool.clone(), Some(ai.clone()));
        let city = CityClient::new(
            pool,
            Source {
                city_url: url,
                city_instance: "synthetic".into(),
            },
            "synthetic",
        )
        .unwrap();
        let run_id: i64 = sqlx::query_scalar(
            "INSERT INTO city_runs(city_url,city_instance,external_run_id)
            VALUES ($1,'synthetic','synthetic') RETURNING id",
        )
        .bind(&city.source.city_url)
        .fetch_one(&city.pool)
        .await
        .unwrap();
        let run = city.bind_run(run_id, "synthetic".into());
        let mut case = Case::decode(json!({"id":"case-synthetic","city_case":"city-synthetic","opened_n":1,
            "bank":"SYN","customer":"caller-synthetic","message":"message-synthetic","language":"en","intent":"theft",
            "source_accounts":[],"evidence":[],"closed":false,"record":{"steps":[],"llm_cost_usd":0.0}})).unwrap();
        sqlx::query("INSERT INTO engine_cases(id,run_id,city_case,state) VALUES ($1,$2,$3,$4)")
            .bind(&case.id)
            .bind(run_id)
            .bind(&case.city_case)
            .bind(serde_json::to_value(&case).unwrap())
            .execute(&city.pool)
            .await
            .unwrap();
        let clock = Clock::fixture(
            parse_time("2041-07-01T12:00:00Z").unwrap(),
            parse_time("2041-07-01T13:00:00Z").unwrap(),
            false,
        );
        let inputs = |signal| {
            (
                Claim::default(),
                vec![
                    Evidence {
                        id: "current_trace".into(),
                        detail: json!(true),
                    },
                    Evidence {
                        id: "account_activity".into(),
                        detail: if signal == 4 {
                            json!("synthetic-force-sol-error")
                        } else {
                            json!(signal)
                        },
                    },
                    Evidence {
                        id: "caller_claim".into(),
                        detail: json!("synthetic-private-claim"),
                    },
                ],
            )
        };
        let mut account: Account = serde_json::from_value(json!({"account_id":"synthetic-target",
            "bank":"SYN","type":"PERSONAL","opened":"2030-01-01","monthly":[],"view":"FULL",
            "customer_id":"synthetic-recipient","owner":"","phone":"","balance":100,"freezes":[]}))
        .unwrap();
        for (index, (key, expected)) in [("first", "WITHHELD_UNCERTAIN"), ("revised", "INVOLVED")]
            .into_iter()
            .enumerate()
        {
            engine
                .start_judgment(
                    &run,
                    &case,
                    &account,
                    (key, Judge::Legacy),
                    inputs(index),
                    &clock,
                )
                .await
                .unwrap();
            engine
                .start_judgment(
                    &run,
                    &case,
                    &account,
                    (key, Judge::Legacy),
                    inputs(index),
                    &clock,
                )
                .await
                .unwrap();
            tokio::time::timeout(Duration::from_secs(2), async {
                while calls.load(Ordering::SeqCst) == index {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            engine
                .collect_judgments(&run, &mut case, &clock)
                .await
                .unwrap();
            assert_eq!(case.record["steps"].as_array().unwrap().len(), index);
            gate.add_permits(1);
            tokio::time::timeout(Duration::from_secs(2), async {
                loop {
                    engine
                        .collect_judgments(&run, &mut case, &clock)
                        .await
                        .unwrap();
                    if case.record["steps"].as_array().unwrap().len() > index {
                        break;
                    }
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            let step = &case.record["steps"][index];
            assert_eq!(step["result"], expected);
            assert!(step["usage"]["input_tokens"].is_number());
            assert!(
                !step["reason"]
                    .as_str()
                    .unwrap()
                    .contains("synthetic-private-claim")
            );
            assert!(
                step["evidence"]
                    .as_array()
                    .unwrap()
                    .contains(&json!("current_trace"))
            );
            if expected == "WITHHELD_UNCERTAIN" {
                assert!(step["unsure"].is_string());
            }
        }
        let restarted = Engine::new(city.pool.clone(), Some(ai.clone()));
        restarted
            .start_judgment(
                &run,
                &case,
                &account,
                ("revised", Judge::Legacy),
                inputs(1),
                &clock,
            )
            .await
            .unwrap();

        let AccountView::Full { freezes, .. } = &mut account.view else {
            unreachable!()
        };
        freezes.push(Freeze {
            freeze_id: "synthetic-final".into(),
            account_id: account.account_id.clone(),
            amount: 90,
            kind: "PERMANENT".into(),
            basis: None,
            status: "ACTIVE".into(),
        });
        let mut decision_ai = ai;
        decision_ai.configure_synthetic_decision(&city.source.city_url);
        let switched = Engine::new(city.pool.clone(), Some(decision_ai));
        for (engine, judge) in [
            (&restarted, Judge::Legacy),
            (&switched, Judge::Decision),
            (&switched, Judge::Sol),
        ] {
            engine
                .start_judgment(
                    &run,
                    &case,
                    &account,
                    ("new-facts-after-freeze", judge),
                    inputs(2),
                    &clock,
                )
                .await
                .unwrap();
        }
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM engine_judgments")
                .fetch_one(&city.pool)
                .await
                .unwrap(),
            2
        );
        assert_eq!(calls.load(Ordering::SeqCst), 2);

        let AccountView::Full { freezes, .. } = &mut account.view else {
            unreachable!()
        };
        freezes.clear();
        let mut assessment = crate::engine::Assessment {
            bank: account.bank.clone(),
            account: account.account_id.clone(),
            key: "verified".into(),
            tier: crate::engine::AssessmentTier::Suspected,
            model_involved: false,
            model_checked: false,
            decision_involved: false,
            sol_asked: false,
            decision_fallback: false,
            independent_signals: 1,
        };
        for digest in ["auth-failure", "malformed-response", "invalid-usage"] {
            let decision_key = format!("decision:{digest}");
            let sol_key = format!("sol:{digest}");
            gate.add_permits(1);
            switched
                .start_judgment(
                    &run,
                    &case,
                    &account,
                    (&decision_key, Judge::Decision),
                    inputs(3),
                    &clock,
                )
                .await
                .unwrap();
            // No second start or City clock advancement: the same worker must enqueue its fallback.
            tokio::time::timeout(Duration::from_secs(2), async {
                while completed(&case, &sol_key).is_none() {
                    switched
                        .collect_judgments(&run, &mut case, &clock)
                        .await
                        .unwrap();
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .unwrap();
            let decision = completed(&case, &decision_key).unwrap();
            let sol = completed(&case, &sol_key).unwrap();
            assert_eq!(decision["provider_unavailable"], true);
            assert_eq!(decision["validation"], "WITHHELD_UNAVAILABLE");
            assert_eq!(sol["answered"], true);
            assessment.model_involved = validated(Some(sol), "involved");
            assessment.decision_fallback =
                decision["provider_unavailable"] == true && sol["answered"] == true;
            assert!(super::super::fraud::can_confirm(&assessment, false, true));
        }
        assert_eq!(calls.load(Ordering::SeqCst), 5);
        let failed_key = "sol:failed";
        gate.add_permits(1);
        switched
            .start_judgment(
                &run,
                &case,
                &account,
                (failed_key, Judge::Sol),
                inputs(4),
                &clock,
            )
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(2), async {
            while completed(&case, failed_key).is_none() {
                switched
                    .collect_judgments(&run, &mut case, &clock)
                    .await
                    .unwrap();
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        let failed = completed(&case, failed_key).unwrap();
        assert_eq!(failed["validation"], "WITHHELD_UNAVAILABLE");
        assert!(failed["sol_asked"] == false && failed["answered"] == false);
        assessment.model_involved = false;
        assessment.decision_fallback = false;
        assessment.decision_involved = true;
        assessment.sol_asked = failed["sol_asked"] == true;
        assert!(!super::super::fraud::can_confirm(&assessment, true, true));
        assert!(!case.record.to_string().contains("synthetic-private-claim"));
        provider.abort();
    }
}
