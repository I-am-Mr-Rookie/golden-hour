use std::time::Duration;

use reqwest::header::HeaderValue;
use serde::Deserialize;
use serde_json::{Value, json};

use super::transport::Provider;
use super::{
    AiError, Assessment, Disposition, Evidence, JUDGE, Reason, Verdict, env_text, validate_verdict,
};

const MODEL: &str = "google/gemini-decision-2";
const URL: &str = "https://openrouter.ai/api/v1/decisions";
const TIMEOUT: Duration = Duration::from_millis(2500);

pub(super) fn settings(isolated: bool) -> Result<Option<(Provider, String)>, AiError> {
    let Some(id) = env_text("AI_DECISION_MODEL")?.filter(|id| !id.is_empty()) else {
        return Ok(None);
    };
    if isolated {
        return Err(AiError::new("Benchmark mode cannot use paid providers"));
    }
    provider(id, env_text("OPENROUTER_API_KEY")?, URL).map(Some)
}

pub(super) fn provider(
    id: String,
    key: Option<String>,
    url: &str,
) -> Result<(Provider, String), AiError> {
    if id != MODEL {
        return Err(AiError::new("Invalid AI_DECISION_MODEL setting"));
    }
    let key = key
        .filter(|key| !key.is_empty() && key.bytes().all(|byte| byte.is_ascii_graphic()))
        .ok_or_else(|| AiError::new("AI_DECISION_MODEL requires a valid OPENROUTER_API_KEY"))?;
    let invalid = || AiError::new("Invalid decision provider configuration");
    let mut key = HeaderValue::from_str(&format!("Bearer {key}")).map_err(|_| invalid())?;
    key.set_sensitive(true);
    Ok((
        Provider {
            name: "openrouter",
            url: url.parse().map_err(|_| invalid())?,
            key,
            timeout: TIMEOUT,
            benchmark: None,
        },
        id,
    ))
}

pub(super) fn form(model: &str, state: &Value, evidence: &[Evidence], boundary: &str) -> Value {
    let mut questions = json!({
        "verdict": {
            "type": "choice",
            "instructions": format!("{boundary}\n{JUDGE} {}", super::JUDGE_GUIDANCE),
            "criteria": {
                "involved": "Current bank evidence supports involvement.",
                "honest": "Current bank evidence fits verified ordinary activity.",
                "unclear": "Critical records are missing or the evidence does not distinguish these explanations.",
            },
        },
        "reason": {
            "type": "choice",
            "instructions": "Which reason best explains the assessment of the account?",
            "criteria": {
                "trace_and_independent_signals": "The money trail and at least one independent sign support involvement.",
                "ordinary_activity": "The activity fits ordinary use.",
                "conflicting_signals": "Signs point both ways.",
                "insufficient_evidence": "Key records are missing.",
            },
        },
    });
    for item in evidence {
        questions[format!("ev_{}", item.id)] = json!({
            "type": "noul",
            "instructions": format!("Does the bank evidence item {} materially support the assessment of this account? An unverified caller story does not.", item.id),
        });
    }
    json!({"model": model, "state": state.to_string(), "questions": questions})
}

#[derive(Deserialize)]
pub(super) struct Tokens {
    #[serde(alias = "input_tokens")]
    pub(super) prompt_tokens: i64,
    #[serde(alias = "output_tokens")]
    pub(super) completion_tokens: i64,
    pub(super) cost: Option<f64>,
}

pub(super) fn parse(answers: &Value, evidence: &[Evidence]) -> Result<Option<Verdict>, AiError> {
    let invalid = || AiError::new("Decision response did not match its questions");
    let probability = |value: &Value| {
        value
            .as_f64()
            .filter(|p| (0.0..=1.0).contains(p))
            .ok_or_else(invalid)
    };
    if answers
        .as_object()
        .is_none_or(|answers| answers.len() != evidence.len() + 2)
    {
        return Err(invalid());
    }
    let verdict = &answers["verdict"];
    let choice = verdict["choice"].as_str().ok_or_else(invalid)?;
    let disposition =
        serde_json::from_value::<Disposition>(verdict["choice"].clone()).map_err(|_| invalid())?;
    let probabilities = &verdict["probabilities"];
    let confidence = probability(&probabilities[choice])?;
    for key in ["involved", "honest", "unclear"] {
        if probability(&probabilities[key])? > confidence {
            return Err(invalid());
        }
    }
    let reason_code = serde_json::from_value::<Reason>(answers["reason"]["choice"].clone())
        .map_err(|_| invalid())?;
    let mut evidence_ids = Vec::new();
    for item in evidence {
        if probability(&answers[format!("ev_{}", item.id)]["noul"])? >= 0.5 {
            evidence_ids.push(item.id.clone());
        }
    }
    let value = Assessment {
        disposition,
        confidence,
        evidence_ids,
        reason_code,
        uncertainty_code: None,
    }
    .into_verdict();
    if disposition == Disposition::Unclear || confidence < 0.75 || value.evidence_ids.is_empty() {
        return Ok(None);
    }
    if value.disposition == Disposition::Unclear || !validate_verdict(&value, evidence) {
        return Err(invalid());
    }
    Ok(Some(value))
}
