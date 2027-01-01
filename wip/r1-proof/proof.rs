use super::{Assessment, AssessmentTier, fraud, judgments::{self, Judge}};
use crate::ai::{AiClient, BudgetScope, Claim, Evidence, Verdict, AiResult};
use axum::{Json, Router, extract::State, routing::post};
use serde::{Serialize, Deserialize};
use serde_json::{Value, json};

#[derive(Deserialize)]
struct JudgeInput { id: String, claim: Claim, evidence: Vec<InputEvidence>, fallback: Option<bool> }
#[derive(Deserialize)]
struct InputEvidence { id: String, detail: Value }

pub(crate) fn has_commit1_citation_gate() -> bool {
    let assess = |id: &str| {
        judgments::model_data(AiResult {
            value: Verdict { disposition: crate::ai::Disposition::Involved, confidence: 0.99,
                evidence_ids: vec![id.to_owned()], reason: "Current evidence".into(), uncertainty: None },
            usage: None, reason: crate::ai::JUDGE_VALIDATED, uncertain: false,
        }, Judge::Decision)
    };
    assess("caller_claim")["validation"] == "WITHHELD_MISSING_BANK_CITATIONS"
        && assess("current_trace")["validation"] == "VALIDATED"
        && assess("account_activity")["validation"] == "VALIDATED"
}

pub(crate) async fn serve() {
    assert!(has_commit1_citation_gate(), "candidate lacks Commit 1 Decision citation gate");
    let mode = std::env::var("PROOF_MODE").unwrap();
    let port = std::env::var("PORT").unwrap();
    let pool = sqlx::PgPool::connect(&std::env::var("DATABASE_URL").unwrap()).await.unwrap();
    sqlx::migrate!().run(&pool).await.unwrap();
    let ai = AiClient::from_env(pool).unwrap();
    match mode.as_str() {
        "decision" | "wrong" => assert!(ai.decision_enabled() && ai.status()["primary"]["mode"] == "official"),
        "sol" => assert!(!ai.decision_enabled() && ai.status()["primary"]["mode"] == "benchmark" && ai.status()["primary"]["strong_model"] == "gpt-6.2-sol"),
        _ => panic!("invalid proof role"),
    }
    let router = Router::new().route("/ready", axum::routing::get(|| async {"ready"}))
        .route("/judge", post(judge)).route("/apply", post(apply)).route("/risk", post(risk))
        .route("/followup", post(followup)).with_state((ai, mode));
    let listener = tokio::net::TcpListener::bind(format!("127.0.0.1:{port}")).await.unwrap();
    axum::serve(listener, router).await.unwrap();
}

async fn judge(State((ai, mode)): State<(AiClient, String)>, Json(input): Json<JudgeInput>) -> Json<Value> {
    let scope = BudgetScope { caller: &input.id, run: "golden-hour-decision-proof" };
    let evidence: Vec<_> = input.evidence.into_iter().map(|e| Evidence{id:e.id, detail:e.detail}).collect();
    let (result, role): (AiResult<Verdict>, Judge) = if mode == "sol" {
        (ai.judge_sol(scope, &input.claim, &evidence).await,
         if input.fallback == Some(true) { Judge::Fallback } else { Judge::Sol })
    } else {
        (ai.decision_judge(scope, &input.claim, &evidence).await.unwrap(), Judge::Decision)
    };
    let error = !matches!(result.reason, crate::ai::JUDGE_VALIDATED | crate::ai::DECISION_UNSURE | crate::ai::JUDGE_INVALID_CITATIONS);
    let timeout = result.reason.contains("timed out") || result.reason.contains("deadline exceeded");
    let mut data = judgments::model_data(result, role);
    data["proof_error"] = json!(error);
    data["proof_timeout"] = json!(timeout);
    Json(data)
}

#[derive(Deserialize)]
struct FollowupInput { tier: AssessmentTier, eligible: bool, normal_followup: bool, decision: Value }
fn ask_sol(x: &FollowupInput) -> bool {
    x.eligible && (x.decision["provider_unavailable"] == true
        || x.normal_followup && matches!(x.tier, AssessmentTier::Involved | AssessmentTier::Suspected)
            && (judgments::validated(Some(&x.decision), "involved")
                || x.decision["validation"] == "WITHHELD_UNCERTAIN"))
}

async fn followup(Json(x): Json<FollowupInput>) -> Json<Value> {
    Json(json!({"ask":ask_sol(&x)}))
}

#[derive(Deserialize)]
struct RiskInput {
    source: Value,
    receiver: Value,
    histories: Vec<(crate::trace::AccountKey, crate::trace::AccountTransfers)>,
    accounts: Vec<crate::trace::Account>,
    transfers: Vec<crate::trace::Transfer>,
    root_transfer: crate::trace::Transfer,
    root_ref: String,
    as_of: String,
    source_sim: bool,
    balance: u64,
}
async fn risk(Json(x): Json<RiskInput>) -> Result<Json<Value>, axum::http::StatusCode> {
    use crate::trace::{Account, Claim, TraceState};
    let invalid = axum::http::StatusCode::UNPROCESSABLE_ENTITY;
    let receiver: crate::city::Account = serde_json::from_value(x.receiver.clone()).map_err(|_| invalid)?;
    let target: Account = serde_json::from_value(x.receiver).map_err(|_| invalid)?;
    let source: Account = serde_json::from_value(x.source).map_err(|_| invalid)?;
    let mut state = TraceState::default();
    for account in x.accounts {
        state.observe_account(account).map_err(|_| invalid)?;
    }
    for (key, page) in x.histories {
        state.observe_history(key, page).map_err(|_| invalid)?;
    }
    for transfer in x.transfers {
        state.observe_transfer(transfer).map_err(|_| invalid)?;
    }
    let claim = Claim { ref_id:x.root_ref, customer_id:"proof-caller".into(), from:source.key(), to:Some(target.key()), amount:None };
    state.add_claim(claim, x.root_transfer, &source).map_err(|_| invalid)?;
    let snapshot = state.snapshot(&x.as_of).map_err(|_| invalid)?;
    let case = snapshot.cases.first().ok_or(invalid)?;
    let row = case.accounts.iter().find(|row| row.key == target.key()).ok_or(invalid)?;
    let tier = fraud::tier(row, &receiver, x.source_sim, false);
    let signals = fraud::independent_signals(&row.risk, x.source_sim);
    let trace = !case.truncated && case.money.iter().any(|edge| !edge.uncertain && edge.to.as_deref() == Some(&receiver.account_id));
    Ok(Json(json!({"tier":tier,"signals":signals,"retained":row.retained.min(x.balance),"trace":trace,
        "eligible":trace && tier != AssessmentTier::Honest && !fraud::is_business(&receiver)
            && row.risk.new_sender_count > 0})))
}

#[derive(Deserialize)]
struct RuleInput {
    tier: AssessmentTier,
    signals: u8,
    retained: u64,
    trace: bool,
    eligible: bool,
    temporary: bool,
    permanent: bool,
    reversible: bool,
    decision: Value,
    sol: Value,
}
#[derive(Serialize)]
struct RuleOutput { permanent: bool, temporary: bool }
async fn apply(Json(x): Json<RuleInput>) -> Json<RuleOutput> {
    let baseline = matches!(x.tier, AssessmentTier::Involved | AssessmentTier::Suspected);
    let decision_involved = x.eligible && judgments::validated(Some(&x.decision), "involved");
    let tier = if x.eligible && (judgments::validated(Some(&x.decision), "honest") || judgments::validated(Some(&x.sol), "honest")) {
        AssessmentTier::Honest
    } else if x.tier == AssessmentTier::Uncertain && decision_involved {
        AssessmentTier::Suspected
    } else { x.tier };
    let a = Assessment { bank: String::new(), account: String::new(), key: String::new(), tier,
        model_involved: judgments::validated(Some(&x.sol), "involved"), decision_involved: baseline && decision_involved,
        sol_asked: x.sol["sol_asked"] == true,
        decision_fallback: baseline && x.eligible
            && (x.decision["provider_unavailable"] == true || x.decision["validation"] == "WITHHELD_UNCERTAIN")
            && x.sol["answered"] == true,
        independent_signals: x.signals };
    let available = x.trace && x.retained > 0;
    Json(RuleOutput {
        permanent: available && x.permanent && fraud::can_confirm(&a, x.reversible, true),
        temporary: available && x.temporary && fraud::can_freeze(&a, true, true, false, true),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsure_reaches_sol_only_for_eligible_baseline_candidate() {
        for (tier, eligible, validation, verdict, outage, expected) in [
            (AssessmentTier::Suspected, true, "WITHHELD_UNCERTAIN", "", false, true),
            (AssessmentTier::Involved, true, "VALIDATED", "involved", false, true),
            (AssessmentTier::Uncertain, true, "WITHHELD_UNCERTAIN", "", false, false),
            (AssessmentTier::Suspected, false, "WITHHELD_UNCERTAIN", "", false, false),
            (AssessmentTier::Suspected, true, "VALIDATED", "honest", false, false),
            (AssessmentTier::Suspected, true, "WITHHELD_MISSING_BANK_CITATIONS", "involved", false, false),
            (AssessmentTier::Uncertain, true, "WITHHELD_UNAVAILABLE", "", true, true),
        ] {
            let decision = json!({"validation":validation, "verdict":verdict, "provider_unavailable":outage});
            assert_eq!(ask_sol(&FollowupInput{tier, eligible, normal_followup:true, decision}), expected);
        }
    }
}
