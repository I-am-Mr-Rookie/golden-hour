use super::{Case, Engine};
use crate::{
    ai::{
        AiResult, BudgetScope, Claim, Disposition, Evidence, JUDGE_INVALID_CITATIONS,
        JUDGE_VALIDATED, Verdict,
    },
    city::{CityRun, Error},
    runtime::Clock,
};
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::sync::Semaphore;

pub(super) struct Jobs(Arc<Semaphore>);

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
        bank: &str,
        key: &str,
        (claim, inputs): (Claim, Vec<Evidence>),
        clock: &Clock,
    ) -> Result<(), Error> {
        let Some(ai) = self.ai.clone().filter(|_| !clock.closing()) else {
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
        .bind(bank)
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
        tokio::spawn(async move {
            let _slot = slot;
            let result = ai
                .judge(
                    BudgetScope {
                        caller: &caller,
                        run: &scope,
                    },
                    &claim,
                    &inputs,
                )
                .await;
            if sqlx::query(
                "UPDATE engine_judgments SET result=$3 WHERE case_id=$1 AND evidence_key=$2",
            )
            .bind(&case_id)
            .bind(&key)
            .bind(model_data(result))
            .execute(&pool)
            .await
            .is_err()
            {
                eprintln!("Could not persist sanitized judge result");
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

fn model_data(result: AiResult<Verdict>) -> Value {
    let verdict = &result.value;
    let cites_bank = ["current_trace", "account_activity"]
        .iter()
        .all(|id| verdict.evidence_ids.iter().any(|cited| cited == id));
    let has_verdict = matches!(result.reason, JUDGE_VALIDATED | JUDGE_INVALID_CITATIONS);
    let decision = if result.reason == JUDGE_INVALID_CITATIONS {
        "WITHHELD_INVALID_CITATIONS"
    } else if !has_verdict {
        "WITHHELD_UNAVAILABLE"
    } else if result.uncertain {
        "WITHHELD_UNCERTAIN"
    } else if !cites_bank {
        "WITHHELD_MISSING_BANK_CITATIONS"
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
        "citations":verdict.evidence_ids,"reason":if result.reason == JUDGE_VALIDATED { verdict.reason.as_str() } else { result.reason },
        "uncertainty":verdict.uncertainty,"validation":decision,"outcome":outcome,"usage":result.usage})
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ai::AiClient, city::CityClient, intake::Source, runtime::parse_time};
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

    #[ignore = "requires disposable PostgreSQL"]
    #[sqlx::test(migrations = "./migrations")]
    async fn judgment_does_not_wait_and_new_evidence_gets_its_own_audit(pool: PgPool) {
        let gate = Arc::new(Semaphore::new(0));
        let calls = Arc::new(AtomicUsize::new(0));
        let (provider_gate, provider_calls) = (gate.clone(), calls.clone());
        let app = Router::new().route("/v1/responses", post(move |Json(body): Json<Value>| {
            let gate = provider_gate.clone();
            let calls = provider_calls.clone();
            async move {
                let n = calls.fetch_add(1, Ordering::SeqCst);
                assert!(body.to_string().contains("synthetic-private-claim"));
                gate.acquire().await.unwrap().forget();
                let answer = if n == 0 { json!({"disposition":"unclear","confidence":0.55,"evidence_ids":["current_trace"],
                    "reason_code":"insufficient_evidence","uncertainty_code":"weak_signal"}) }
                else { json!({"disposition":"involved","confidence":0.95,"evidence_ids":["current_trace","account_activity"],
                    "reason_code":"trace_and_independent_signals","uncertainty_code":null}) };
                Json(json!({"status":"completed","usage":{"input_tokens":100,"output_tokens":10},
                    "output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":answer.to_string()}]}]}))
            }
        }));
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", socket.local_addr().unwrap());
        let provider = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
        let mut engine = Engine::new(pool.clone());
        engine.ai = Some(Arc::new(AiClient::synthetic(
            pool.clone(),
            format!("{url}/v1/responses").parse().unwrap(),
            reqwest::header::HeaderValue::from_static("Bearer synthetic"),
            None,
        )));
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
                        detail: json!(signal),
                    },
                    Evidence {
                        id: "caller_claim".into(),
                        detail: json!("synthetic-private-claim"),
                    },
                ],
            )
        };
        for (index, (key, expected)) in [("first", "WITHHELD_UNCERTAIN"), ("revised", "INVOLVED")]
            .into_iter()
            .enumerate()
        {
            engine
                .start_judgment(&run, &case, "SYN", key, inputs(index), &clock)
                .await
                .unwrap();
            engine
                .start_judgment(&run, &case, "SYN", key, inputs(index), &clock)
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
            assert_eq!(case.record["steps"][index]["result"], expected);
            assert!(case.record["steps"][index]["usage"]["input_tokens"].is_number());
        }
        let mut restarted = Engine::new(city.pool.clone());
        restarted.ai = engine.ai.clone();
        restarted
            .start_judgment(&run, &case, "SYN", "revised", inputs(1), &clock)
            .await
            .unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM engine_judgments")
                .fetch_one(&city.pool)
                .await
                .unwrap(),
            2
        );
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        assert!(!case.record.to_string().contains("synthetic-private-claim"));
        provider.abort();
    }
}
