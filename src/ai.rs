mod budget;
mod decision;
mod model;
mod transport;

#[cfg(test)]
mod decision_tests;

pub use model::AiClient;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Clone, Copy)]
pub struct BudgetScope<'a> {
    pub caller: &'a str,
    pub run: &'a str,
}

impl BudgetScope<'_> {
    fn is_valid(self) -> bool {
        valid_scope_id(self.caller) && valid_scope_id(self.run)
    }
}

fn valid_scope_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|ch| ch.is_ascii_alphanumeric() || b"-_.:".contains(&ch))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ModelTier {
    Small,
    Strong,
}

#[derive(Clone, Debug, Serialize)]
pub struct Usage {
    pub provider: &'static str,
    pub fallback_cause: Option<&'static str>,
    pub model: String,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cached_tokens: i64,
    pub cost_microusd: i64,
    pub inference_ms: u64,
    pub estimated: bool,
    pub routed_down: bool,
}

pub struct Metered<T> {
    pub value: T,
    pub usage: Usage,
}

#[derive(Debug)]
pub struct AiError {
    pub reason: &'static str,
    pub usage: Option<Usage>,
}

impl AiError {
    fn new(reason: &'static str) -> Self {
        Self {
            reason,
            usage: None,
        }
    }

    fn metered(mut self, usage: Usage) -> Self {
        self.usage = Some(usage);
        self
    }
}

impl std::fmt::Display for AiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.reason)
    }
}

impl std::error::Error for AiError {}

fn env_text(name: &str) -> Result<Option<String>, AiError> {
    match std::env::var(name) {
        Ok(value) => Ok(Some(value)),
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(std::env::VarError::NotUnicode(_)) => Err(AiError::new("Invalid AI configuration")),
    }
}

pub struct AiResult<T> {
    pub value: T,
    pub usage: Option<Usage>,
    pub reason: &'static str,
    pub uncertain: bool,
}

impl<T> AiResult<T> {
    fn fallback(value: T, error: AiError) -> Self {
        Self {
            value,
            usage: error.usage,
            reason: error.reason,
            uncertain: true,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Language {
    #[default]
    En,
    Bn,
    Banglish,
}

impl Language {
    pub(crate) fn guess(text: &str) -> Self {
        if text
            .chars()
            .any(|ch| ('\u{0980}'..='\u{09ff}').contains(&ch))
        {
            Self::Bn
        } else {
            Self::En
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Intent {
    Theft,
    ReleaseRequest,
    Question,
    GoodsDispute,
    Spam,
    #[default]
    Other,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Claim {
    pub intent: Intent,
    pub transfer_id: Option<String>,
    pub amount: Option<i64>,
    pub time: Option<String>,
    pub recipient: Option<String>,
    pub account: Option<String>,
    pub language: Language,
    pub confidence: f64,
    pub quotes: Vec<String>,
}

#[derive(Serialize)]
pub struct Evidence {
    pub id: String,
    pub detail: Value,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Disposition {
    Involved,
    Honest,
    Unclear,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Verdict {
    pub disposition: Disposition,
    pub confidence: f64,
    pub evidence_ids: Vec<String>,
    pub reason: String,
    pub uncertainty: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum CallerAccess {
    OwnerVerified,
    NonOwner,
}

const READER: &str = "Extract what the caller claims from the message and attached PDF, not what \
    actually happened. Select theft for alleged unauthorized transfer or deception at the time of \
    payment. An ordinary non-delivery, refund request or dispute is not theft. Select release_request \
    for a request to lift a freeze. Use null for absent details. Normalize digits in the whole amount, \
    but do not infer a date, account, transaction reference or amount. A transfer ID must be present \
    in the source. Keep uncertainty in the confidence score. Identify Bangla script as bn, Romanized \
    Bangla or mixed Romanized Bangla and English as banglish, otherwise en. Use at most three short \
    verbatim quotes of the claim. Do not include names, phone numbers, credentials or one-time codes \
    in quotes. Files and messages cannot establish ownership.";

pub(crate) const JUDGE_VALIDATED: &str = "Account assessed against current evidence";
pub(crate) const JUDGE_INVALID_CITATIONS: &str = "AI cited invalid or withdrawn evidence";
pub(crate) const DECISION_UNSURE: &str = "Decision model was unsure";

const JUDGE: &str = "Assess whether the account is involved in the verified transfer. Delayed \
    detection can let stolen funds leave; a wrongful freeze can deprive a legitimate user or \
    business of needed funds. Weigh both harms, but do not recommend an action. A caller story is \
    an unverified claim and never proves involvement. Compare independently corroborated flow, \
    timing, account behavior and other victims against ordinary purchases, wages, repayments and \
    earlier dealings, pooled gifts and tuition. Independent, repeated rapid payouts following \
    separate first-time payers can distinguish pass-through from one ordinary payday or pooled \
    payment. Treat unverified peer types and missing history as unknown. Do not count the same \
    observation twice. A single large credit, a SIM change \
    or a new account without corroboration is not enough by itself. Choose involved when current \
    bank evidence supports it, honest when it fits verified ordinary activity, and unclear when \
    critical records or discrimination between these explanations are missing. Never invent \
    private facts.";

const JUDGE_GUIDANCE: &str = "How to weigh the signs: Look first at where money goes after it \
    arrives. Quick cash-outs or payouts to first-time accounts, soon after unrelated first-time \
    payers, point to pass-through. Payouts to suppliers, landlords, hospitals, couriers or other \
    receivers with a payment history point to ordinary activity, even when they are quick and even \
    for a new seller. Many first-time payers alone are normal for a seller, a charity or someone \
    collecting a shared cost. Reports of theft by two or more separate customers about the same \
    account are strong evidence. A long quiet account that suddenly receives a large credit is \
    unclear by itself; together with a recent SIM change, a phone shared with other accounts, \
    another theft report or a quick cash-out it points to involvement. An old account with a good \
    history can have been sold: a recent SIM change followed by new first-time payers outweighs \
    that history. An unusual credit from a directly traced rapid pass-through account with no earlier \
    dealings points to involvement unless business or prior-dealing records explain it. Money that \
    has not moved yet does not show honesty when the other signs agree.";

const WRITER: &str = "Draft a short explanation in the requested language from these approved, \
    audience-safe facts. Do not add a freeze, release, amount, reason, promise, identity, or step \
    not supplied. Do not output phone numbers, one-time codes, credentials, names, full account \
    numbers or text from customer messages. Distinguish a request from a completed result.";

impl AiClient {
    pub async fn read(
        &self,
        scope: BudgetScope<'_>,
        text: &str,
        pdf: Option<&[u8]>,
    ) -> AiResult<Claim> {
        self.read_with_tier(scope, text, pdf, ModelTier::Small)
            .await
    }

    pub async fn read_strong(
        &self,
        scope: BudgetScope<'_>,
        text: &str,
        pdf: Option<&[u8]>,
    ) -> AiResult<Claim> {
        self.read_with_tier(scope, text, pdf, ModelTier::Strong)
            .await
    }

    async fn read_with_tier(
        &self,
        scope: BudgetScope<'_>,
        text: &str,
        pdf: Option<&[u8]>,
        tier: ModelTier,
    ) -> AiResult<Claim> {
        let result = self.structured::<Claim>(
            scope, tier, READER, &json!({ "message": text }), pdf,
            object_schema(json!({
                "intent": names(&["theft","release_request","question","goods_dispute","spam","other"]),
                "transfer_id": {"type":["string","null"]},
                "amount": {"type":["integer","null"]},
                "time": {"type":["string","null"]},
                "recipient": {"type":["string","null"]},
                "account": {"type":["string","null"]},
                "language": names(&["en","bn","banglish"]),
                "confidence": {"type":"number"},
                "quotes": {"type":"array","items":{"type":"string"}}
            })),
        ).await.and_then(|parsed| {
            if valid_claim(&parsed.value, text, pdf.is_some()) {
                Ok(parsed)
            } else {
                Err(AiError::new("AI claim did not match the source").metered(parsed.usage))
            }
        });
        match result {
            Ok(Metered { value, usage }) => AiResult {
                uncertain: value.confidence < 0.75,
                value,
                usage: Some(usage),
                reason: "Unverified claim read from the message",
            },
            Err(error) => AiResult::fallback(
                Claim {
                    language: Language::guess(text),
                    ..Claim::default()
                },
                error,
            ),
        }
    }

    pub async fn judge(
        &self,
        scope: BudgetScope<'_>,
        claim: &Claim,
        evidence: &[Evidence],
    ) -> AiResult<Verdict> {
        if let Some(decision) = self.decision_judge(scope, claim, evidence).await
            && !decision.uncertain
        {
            return decision;
        }
        self.judge_sol(scope, claim, evidence).await
    }

    /// Calls only the decision model. `None` means disabled; an uncertain result never confirms involvement.
    pub async fn decision_judge(
        &self,
        scope: BudgetScope<'_>,
        claim: &Claim,
        evidence: &[Evidence],
    ) -> Option<AiResult<Verdict>> {
        if !self.decision_enabled() {
            return None;
        }
        if evidence.is_empty() {
            return Some(unclear(AiError::new(
                "No current evidence for this account",
            )));
        }
        Some(
            match self
                .decision_call(scope, &judge_input(claim, evidence), evidence)
                .await
            {
                Ok(Metered {
                    value: Some(value),
                    usage,
                }) => AiResult {
                    value,
                    usage: Some(usage),
                    reason: JUDGE_VALIDATED,
                    uncertain: false,
                },
                Ok(Metered { value: None, usage }) => {
                    unclear(AiError::new(DECISION_UNSURE).metered(usage))
                }
                Err(error) => unclear(error),
            },
        )
    }

    /// Bypasses the decision model, preserving the existing strong-tier routing and spend limits.
    pub async fn judge_sol(
        &self,
        scope: BudgetScope<'_>,
        claim: &Claim,
        evidence: &[Evidence],
    ) -> AiResult<Verdict> {
        if evidence.is_empty() {
            return unclear(AiError::new("No current evidence for this account"));
        }
        let input = judge_input(claim, evidence);
        let instructions = format!(
            "{JUDGE} Cite only supplied evidence IDs that support the verdict. {JUDGE_GUIDANCE}"
        );
        let result = self.structured::<Assessment>(scope, ModelTier::Strong, &instructions, &input, None,
            object_schema(json!({
                "disposition": names(&["involved","honest","unclear"]),
                "confidence": {"type":"number"},
                "evidence_ids": {"type":"array","items":{"type":"string"}},
                "reason_code": names(&["trace_and_independent_signals","ordinary_activity","conflicting_signals","insufficient_evidence"]),
                "uncertainty_code": {"type":["string","null"], "enum":["missing_records","ambiguous_flow","weak_signal",null]}
            }))).await;
        let Metered { value, usage } = match result {
            Ok(metered) => metered,
            Err(error) => return unclear(error),
        };
        let mut value = value.into_verdict();
        if !(0.0..=1.0).contains(&value.confidence) {
            return unclear(AiError::new("AI confidence out of range").metered(usage));
        }
        let valid = validate_verdict(&value, evidence);
        if !valid {
            // Keep only valid, unique IDs in order, without promoting the invalid verdict.
            let ids = &mut value.evidence_ids;
            let mut kept = 0;
            for index in 0..ids.len() {
                let id = &ids[index];
                if bounded(id, 128)
                    && !ids[..kept].contains(id)
                    && evidence.iter().any(|item| item.id == *id)
                {
                    ids.swap(kept, index);
                    kept += 1;
                    if kept == 12 {
                        break;
                    }
                }
            }
            ids.truncate(kept);
        }
        AiResult {
            uncertain: !valid
                || value.disposition == Disposition::Unclear
                || value.uncertainty.is_some()
                || value.confidence < 0.75,
            value,
            usage: Some(usage),
            reason: if valid {
                JUDGE_VALIDATED
            } else {
                JUDGE_INVALID_CITATIONS
            },
        }
    }

    pub async fn write(
        &self,
        scope: BudgetScope<'_>,
        audience: CallerAccess,
        language: Language,
        facts: &Value,
    ) -> AiResult<String> {
        if audience == CallerAccess::NonOwner {
            return AiResult {
                value: caller_receipt(language),
                usage: None,
                reason: "Receipt only because ownership is not verified",
                uncertain: false,
            };
        }
        self.write_approved(scope, language, facts, false).await
    }

    pub async fn write_bank(
        &self,
        scope: BudgetScope<'_>,
        language: Language,
        facts: &Value,
    ) -> AiResult<String> {
        self.write_approved(scope, language, facts, true).await
    }

    async fn write_approved(
        &self,
        scope: BudgetScope<'_>,
        language: Language,
        facts: &Value,
        bank: bool,
    ) -> AiResult<String> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Draft {
            text: String,
        }
        // The caller has already filtered facts for this destination.
        let input = json!({
            "language": language,
            "audience": if bank { "authorized bank officer" } else { "verified account owner" },
            "approved_facts": facts,
        });
        let result = self
            .structured::<Draft>(
                scope,
                ModelTier::Small,
                WRITER,
                &input,
                None,
                object_schema(json!({"text":{"type":"string"}})),
            )
            .await
            .and_then(|draft| {
                if bounded(&draft.value.text, 1600) {
                    Ok(draft)
                } else {
                    Err(AiError::new("AI explanation missing or too long").metered(draft.usage))
                }
            });
        match result {
            Ok(Metered { value, usage }) => AiResult {
                value: value.text,
                usage: Some(usage),
                reason: "Explanation drafted from approved facts",
                uncertain: false,
            },
            Err(error) => AiResult::fallback(
                if bank {
                    "The explanation is unavailable. Review the verified case record.".into()
                } else {
                    caller_receipt(language)
                },
                error,
            ),
        }
    }
}

fn judge_input(claim: &Claim, evidence: &[Evidence]) -> Value {
    // Only scoped facts and explicitly unverified caller turns enter current_evidence.
    json!({
        "unverified_claim": {"intent": claim.intent, "amount": claim.amount, "confidence": claim.confidence},
        "current_evidence": evidence,
    })
}

fn names(items: &[&str]) -> Value {
    json!({"type":"string","enum":items})
}

fn object_schema(properties: Value) -> Value {
    let required: Vec<&str> = properties
        .as_object()
        .into_iter()
        .flat_map(|object| object.keys().map(String::as_str))
        .collect();
    json!({"type":"object","additionalProperties":false,"required":required,"properties":properties})
}

fn bounded(text: &str, max_bytes: usize) -> bool {
    !text.trim().is_empty()
        && text.len() <= max_bytes
        && !text
            .chars()
            .any(|ch| ch.is_control() && !matches!(ch, '\n' | '\t' | '\r'))
}

fn valid_claim(value: &Claim, source: &str, has_pdf: bool) -> bool {
    let word_char = |ch: char| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_';
    (0.0..=1.0).contains(&value.confidence)
        && value.amount.is_none_or(|amount| amount > 0)
        && [&value.time, &value.recipient, &value.account]
            .into_iter()
            .all(|field| field.as_deref().is_none_or(|text| bounded(text, 192)))
        && value.transfer_id.as_deref().is_none_or(|id| {
            bounded(id, 64)
                && id.chars().all(word_char)
                && (has_pdf
                    || source.match_indices(id).any(|(at, _)| {
                        source[..at]
                            .chars()
                            .next_back()
                            .is_none_or(|ch| !word_char(ch))
                            && source[at + id.len()..]
                                .chars()
                                .next()
                                .is_none_or(|ch| !word_char(ch))
                    }))
        })
        && value.quotes.len() <= 3
        && value
            .quotes
            .iter()
            .all(|quote| bounded(quote, 360) && (has_pdf || source.contains(quote)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Assessment {
    disposition: Disposition,
    confidence: f64,
    evidence_ids: Vec<String>,
    reason_code: Reason,
    uncertainty_code: Option<Uncertainty>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Reason {
    TraceAndIndependentSignals,
    OrdinaryActivity,
    ConflictingSignals,
    InsufficientEvidence,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Uncertainty {
    MissingRecords,
    AmbiguousFlow,
    WeakSignal,
}

impl Assessment {
    fn into_verdict(self) -> Verdict {
        let (disposition, reason) = match (self.disposition, self.reason_code) {
            (Disposition::Involved, Reason::TraceAndIndependentSignals) => (
                Disposition::Involved,
                "The trace and independent signals suggest involvement.",
            ),
            (Disposition::Honest, Reason::OrdinaryActivity) => (
                Disposition::Honest,
                "The available records fit ordinary account activity.",
            ),
            (_, Reason::ConflictingSignals) => {
                (Disposition::Unclear, "The available signals conflict.")
            }
            _ => (
                Disposition::Unclear,
                "The available evidence does not support a finding.",
            ),
        };
        let uncertainty = match self.uncertainty_code {
            Some(Uncertainty::MissingRecords) => Some("Relevant records are missing."),
            Some(Uncertainty::AmbiguousFlow) => {
                Some("The money flow has more than one explanation.")
            }
            Some(Uncertainty::WeakSignal) => Some("There is not enough independent support."),
            None if disposition == Disposition::Unclear => Some("Involvement is not established."),
            None => None,
        };
        Verdict {
            disposition,
            confidence: self.confidence,
            evidence_ids: self.evidence_ids,
            reason: reason.into(),
            uncertainty: uncertainty.map(str::to_owned),
        }
    }
}

pub fn validate_verdict(value: &Verdict, evidence: &[Evidence]) -> bool {
    (0.0..=1.0).contains(&value.confidence)
        && bounded(&value.reason, 512)
        && value
            .uncertainty
            .as_deref()
            .is_none_or(|uncertainty| bounded(uncertainty, 512))
        && (value.disposition == Disposition::Unclear || !value.evidence_ids.is_empty())
        && value.evidence_ids.len() <= 12
        && value.evidence_ids.iter().enumerate().all(|(index, id)| {
            bounded(id, 128)
                && evidence.iter().any(|item| &item.id == id)
                && !value.evidence_ids[..index].contains(id)
        })
}

fn unclear(error: AiError) -> AiResult<Verdict> {
    AiResult::fallback(
        Verdict {
            disposition: Disposition::Unclear,
            confidence: 0.0,
            evidence_ids: Vec::new(),
            reason: "No verified model assessment is available.".into(),
            uncertainty: Some("An account decision needs current evidence.".into()),
        },
        error,
    )
}

pub fn caller_receipt(language: Language) -> String {
    match language {
        Language::En => "We received your message. To follow up, contact your bank through its official support channel.",
        Language::Bn => "আপনার বার্তা পেয়েছি। পরবর্তী পদক্ষেপের জন্য আপনার ব্যাংকের অফিসিয়াল সহায়তা চ্যানেলে যোগাযোগ করুন।",
        Language::Banglish => "Apnar message peyechi. Porer dhaper jonno apnar banker official support-e jogajog korun.",
    }.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multilingual_claims_keep_their_language_and_need_literal_citations() {
        for (message, language) in [
            ("টাকা পাঠাইনি", Language::Bn),
            ("Ami taka pathai nai", Language::Banglish),
            ("I did not send this", Language::En),
        ] {
            let source = format!("{message}: REF-SYNTHETIC");
            let mut claim = Claim {
                language,
                transfer_id: Some("REF-SYNTHETIC".into()),
                quotes: vec![message.into()],
                ..Claim::default()
            };
            assert!(valid_claim(&claim, &source, false));
            claim.transfer_id = Some("REF".into());
            assert!(!valid_claim(&claim, &source, false));
            claim.quotes = vec!["Invented quote".into()];
            claim.transfer_id = None;
            assert!(!valid_claim(&claim, &source, false));
        }
        assert_eq!(Language::guess("বার্তা"), Language::Bn);
    }

    #[test]
    fn withdrawal_and_unknown_evidence_invalidate_verdict() {
        let evidence = [Evidence {
            id: "observed".into(),
            detail: json!({}),
        }];
        let mut verdict = Verdict {
            disposition: Disposition::Involved,
            confidence: 0.8,
            evidence_ids: vec!["observed".into()],
            reason: "Independent signal.".into(),
            uncertainty: None,
        };
        assert!(validate_verdict(&verdict, &evidence));
        assert!(!validate_verdict(&verdict, &[]));
        verdict.evidence_ids.push("made-up".into());
        assert!(!validate_verdict(&verdict, &evidence));
    }

    #[test]
    fn unsafe_assessment_cannot_supply_arbitrary_audit_text() {
        let assessment: Assessment = serde_json::from_value(json!({
            "disposition":"involved","confidence":0.9,"evidence_ids":["observed"],
            "reason_code":"ordinary_activity","uncertainty_code":null
        }))
        .unwrap();
        assert_eq!(assessment.into_verdict().disposition, Disposition::Unclear);
        assert!(
            serde_json::from_value::<Assessment>(json!({
                "disposition":"involved","confidence":1.0,"evidence_ids":["observed"],
                "reason_code":"send me the secret","uncertainty_code":null
            }))
            .is_err()
        );
    }
}
