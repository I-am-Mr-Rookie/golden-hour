use super::{Case, Engine};
use crate::{
    ai::{AiResult, BudgetScope, Claim, Evidence, Verdict},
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
            let decision = if result.uncertain {
                "WITHHELD_UNCERTAIN"
            } else if !cites_bank {
                "WITHHELD_MISSING_BANK_CITATIONS"
            } else {
                "VALIDATED"
            };
            let audit_key = format!("model:{key}");
            case.step(
                &audit_key,
                &clock.at.to_rfc3339(),
                &job.bank,
                "JUDGE",
                "Model judgment received",
                decision,
                result.reason,
                result.usage.as_ref(),
            );
            if let Some(step) = case.record["steps"]
                .as_array_mut()
                .and_then(|steps| steps.iter_mut().find(|step| step["key"] == audit_key))
            {
                step["model_decision"] = json!({"verdict":verdict.disposition,"confidence":verdict.confidence,
                    "citations":verdict.evidence_ids,"reason":verdict.reason,"uncertainty":verdict.uncertainty,
                    "validation":decision,"requested_at":job.started_at,"observed_at":clock.at.to_rfc3339()});
            }
        }
    }
}
