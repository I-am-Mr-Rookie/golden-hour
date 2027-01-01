use super::{Case, Engine};
use crate::{
    ai::{AiResult, BudgetScope, Claim, Disposition, Evidence, JUDGE_VALIDATED, Verdict},
    city::CityRun,
    runtime::Clock,
};
use serde_json::json;
use std::{
    collections::HashMap,
    sync::Mutex,
    time::{Duration, Instant},
};
use tokio::task::JoinHandle;

#[derive(Default)]
pub(super) struct Jobs(Mutex<HashMap<String, Job>>);
struct Job {
    case: String,
    bank: String,
    started_at: String,
    started: Instant,
    handle: JoinHandle<AiResult<Verdict>>,
}

impl Engine {
    pub(super) fn start_judgment(
        &self,
        run: &CityRun,
        case: &Case,
        bank: &str,
        key: &str,
        (claim, inputs): (Claim, Vec<Evidence>),
        clock: &Clock,
    ) {
        let Some(ai) = self.ai.clone().filter(|_| !clock.closing()) else {
            return;
        };
        let mut jobs = self.judgments.0.lock().expect("judge queue lock");
        jobs.retain(|_, job| {
            if job.started.elapsed() < Duration::from_secs(120) {
                return true;
            }
            job.handle.abort();
            false
        });
        if jobs.len() >= 8
            || jobs.contains_key(key)
            || jobs.values().filter(|job| job.case == case.id).count() >= 2
        {
            return;
        }
        let caller = case.customer.clone();
        let scope = run.id.to_string();
        let handle = tokio::spawn(async move {
            ai.judge(
                BudgetScope {
                    caller: &caller,
                    run: &scope,
                },
                &claim,
                &inputs,
            )
            .await
        });
        jobs.insert(
            key.into(),
            Job {
                case: case.id.clone(),
                bank: bank.into(),
                started_at: clock.at.to_rfc3339(),
                started: Instant::now(),
                handle,
            },
        );
    }

    pub(super) async fn collect_judgments(&self, case: &mut Case, clock: &Clock) {
        let done = {
            let mut jobs = self.judgments.0.lock().expect("judge queue lock");
            let keys: Vec<_> = jobs
                .iter()
                .filter(|(_, job)| job.case == case.id && job.handle.is_finished())
                .map(|(key, _)| key.clone())
                .collect();
            keys.into_iter()
                .filter_map(|key| jobs.remove(&key).map(|job| (key, job)))
                .collect::<Vec<_>>()
        };
        for (key, job) in done {
            let Ok(result) = job.handle.await else {
                continue;
            };
            let verdict = &result.value;
            let cites_bank = ["current_trace", "account_activity"]
                .iter()
                .all(|id| verdict.evidence_ids.iter().any(|cited| cited == id));
            let has_verdict = result.reason == JUDGE_VALIDATED;
            let decision = if !has_verdict {
                "WITHHELD_INVALID_OR_UNAVAILABLE"
            } else if result.uncertain {
                "WITHHELD_UNCERTAIN"
            } else if !cites_bank {
                "WITHHELD_MISSING_BANK_CITATIONS"
            } else {
                "VALIDATED"
            };
            let audit_key = format!("model:{key}");
            let outcome = if decision == "VALIDATED" {
                match verdict.disposition {
                    Disposition::Honest => "HONEST",
                    Disposition::Involved => "INVOLVED",
                    Disposition::Unclear => "UNCLEAR",
                }
            } else {
                decision
            };
            case.step(
                &audit_key,
                &clock.at.to_rfc3339(),
                &job.bank,
                "JUDGE",
                "Model judgment received",
                outcome,
                if has_verdict {
                    verdict.reason.as_str()
                } else {
                    result.reason
                },
                result.usage.as_ref(),
            );
            if let Some(step) = case.record["steps"]
                .as_array_mut()
                .and_then(|steps| steps.iter_mut().find(|step| step["key"] == audit_key))
            {
                step["model_decision"] = json!({"verdict":has_verdict.then_some(verdict.disposition),
                    "confidence":has_verdict.then_some(verdict.confidence),
                    "citations":verdict.evidence_ids,"reason":if has_verdict { verdict.reason.as_str() } else { result.reason },
                    "uncertainty":verdict.uncertainty,
                    "validation":decision,"requested_at":job.started_at,"observed_at":clock.at.to_rfc3339()});
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ai::AiClient, city::CityClient, intake::Source, runtime::parse_time};
    use axum::{Json, Router, routing::post};
    use serde_json::Value;
    use sqlx::PgPool;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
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
        let run = city.bind_run(91, "synthetic".into());
        let mut case = Case::decode(json!({"id":"case-synthetic","city_case":"city-synthetic","opened_n":1,
            "bank":"SYN","customer":"caller-synthetic","message":"message-synthetic","language":"en","intent":"theft",
            "source_accounts":[],"evidence":[],"closed":false,"record":{"steps":[],"llm_cost_usd":0.0}})).unwrap();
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
            engine.start_judgment(&run, &case, "SYN", key, inputs(index), &clock);
            engine.start_judgment(&run, &case, "SYN", key, inputs(index), &clock);
            tokio::time::timeout(Duration::from_secs(2), async {
                while calls.load(Ordering::SeqCst) == index {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            engine.collect_judgments(&mut case, &clock).await;
            assert_eq!(case.record["steps"].as_array().unwrap().len(), index);
            gate.add_permits(1);
            tokio::time::timeout(Duration::from_secs(2), async {
                loop {
                    engine.collect_judgments(&mut case, &clock).await;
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
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        assert!(!case.record.to_string().contains("synthetic-private-claim"));
        provider.abort();
    }
}
