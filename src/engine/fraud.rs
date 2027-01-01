use super::{Assessment, AssessmentTier, Case};
use crate::{
    city::{Account, AccountTransfers, AccountView, Freeze},
    runtime::parse_time,
    trace::{AccountTrace, RiskAssessment, Route},
};
use chrono::{DateTime, FixedOffset, TimeDelta};
use serde_json::Value;

pub(super) const UPSTREAM_REASON: &str =
    "Money arrived directly from a traced account our code rated involved.";

pub(super) fn tier(
    row: &AccountTrace,
    current: &Account,
    source_sim: bool,
    direct_theft_claim: bool,
    upstream_involved: bool,
) -> AssessmentTier {
    let risk = &row.risk;
    let business = is_business(current);
    if risk.route == Route::Honest || risk.prior_relationship_days > 0 || risk.prior_deal_hint {
        return AssessmentTier::Honest;
    }
    if business || !has_new_sender_coverage(current, risk) {
        return AssessmentTier::Uncertain;
    }
    if risk.route == Route::Involved || direct_theft_claim && risk.prior_pass_through.len() >= 2 {
        return AssessmentTier::Involved;
    }
    if risk.prior_pass_through.len() >= 2 || risk.dormant_outlier || upstream_involved {
        return AssessmentTier::Suspected;
    }
    let unusual = risk.reasons.iter().any(|reason| {
        matches!(
            *reason,
            "one credit exceeded the median full month's incoming total"
                | "one credit exceeded the documented bank range"
        )
    });
    independent(
        risk.rapid_share_percent,
        unusual,
        risk.account_age_days,
        risk.linked_source_accounts,
        source_sim,
    )
}

pub(super) fn has_new_sender_coverage(current: &Account, risk: &RiskAssessment) -> bool {
    matches!(current.view, AccountView::Full { .. })
        && risk.new_sender_count > 0
        && !risk.uncertainty.iter().any(|reason| {
            matches!(
                *reason,
                "history does not establish coverage from the first credit"
                    | "a prior hop mixes funds or lacks detail"
                    | "same-time transfers have no verified order"
            )
        })
}

fn independent(
    rapid: u8,
    unusual: bool,
    age: Option<i64>,
    victims: usize,
    source_sim: bool,
) -> AssessmentTier {
    if rapid >= 50
        || unusual
        || age.is_some_and(|days| (0..=30).contains(&days))
        || victims > 1
        || source_sim
    {
        AssessmentTier::Suspected
    } else {
        AssessmentTier::Uncertain
    }
}

pub(super) fn is_business(account: &Account) -> bool {
    let kind = account.account_type.to_ascii_uppercase();
    ["MERCHANT", "AGENT", "BUSINESS", "SHOP"]
        .iter()
        .any(|tag| kind.contains(tag))
}

pub(super) fn active_hold(account: &Account, kind: &str) -> bool {
    let holds = match &account.view {
        AccountView::Full { freezes, .. } => freezes,
        AccountView::Limited { own_freezes } => own_freezes,
    };
    holds.iter().any(|hold| {
        hold.account_id == account.account_id
            && hold.kind == kind
            && matches!(hold.status.as_str(), "ACTIVE" | "UNDER_REVIEW")
    })
}

pub(super) fn permanent_active(case: &Case, account: &Account) -> bool {
    active_hold(account, "PERMANENT")
        || case.record["freezes"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|hold| {
                hold["bank"] == account.bank
                    && hold["account"] == account.account_id
                    && hold["kind"] == "PERMANENT"
                    && matches!(hold["status"].as_str(), Some("ACTIVE" | "UNDER_REVIEW"))
            })
}

pub(super) fn can_freeze(
    assessment: &Assessment,
    temporary: bool,
    has_temporary_rule: bool,
    reversible: bool,
    decision_required: bool,
) -> bool {
    if !temporary && (has_temporary_rule || assessment.requires_decision(decision_required)) {
        return can_confirm(assessment, reversible, decision_required);
    }
    match assessment.tier {
        AssessmentTier::Involved => true,
        AssessmentTier::Suspected => {
            temporary
                || assessment.model_involved
                || reversible_corroboration(assessment, reversible)
        }
        AssessmentTier::Uncertain | AssessmentTier::Honest => false,
    }
}

pub(super) fn can_confirm(
    assessment: &Assessment,
    reversible: bool,
    decision_required: bool,
) -> bool {
    (if assessment.requires_decision(decision_required) {
        assessment.decision_involved
            && assessment.sol_asked
            && assessment.independent_signals >= 1
            && (assessment.model_involved || reversible)
    } else {
        assessment.model_involved && assessment.independent_signals >= 1
            || reversible_corroboration(assessment, reversible)
    }) && matches!(
        assessment.tier,
        AssessmentTier::Involved | AssessmentTier::Suspected
    )
}

fn reversible_corroboration(assessment: &Assessment, reversible: bool) -> bool {
    reversible && assessment.independent_signals >= 2 && assessment.model_checked
}

pub(super) fn independent_signals(
    risk: &RiskAssessment,
    source_sim: bool,
    upstream_involved: bool,
) -> u8 {
    let unusual = risk.reasons.iter().any(|reason| {
        matches!(
            *reason,
            "one credit exceeded the median full month's incoming total"
                | "one credit exceeded the documented bank range"
        )
    });
    let concentrated_recent_inflow = unusual
        || risk
            .account_age_days
            .is_some_and(|days| (0..=30).contains(&days));
    [
        risk.rapid_share_percent >= 50 || risk.prior_pass_through.len() >= 2,
        concentrated_recent_inflow || risk.dormant_outlier,
        risk.linked_source_accounts > 1,
        source_sim,
        upstream_involved,
    ]
    .into_iter()
    .map(u8::from)
    .sum()
}

pub(super) fn credible_expiry(
    row: &Value,
    rule_minutes: Option<u32>,
) -> Option<DateTime<FixedOffset>> {
    let accepted = parse_time(row["at"].as_str()?).ok()?;
    let observed = row["observed_seconds"].as_i64().filter(|value| *value > 0);
    let printed = rule_minutes
        .map(i64::from)
        .into_iter()
        .chain(
            row["rule_minutes"]
                .as_i64()
                .filter(|minutes| (1..=1440).contains(minutes)),
        )
        .min()
        .map(|minutes| minutes * 60);
    let reported = row["expires_at"]
        .as_str()
        .and_then(|at| parse_time(at).ok())
        .filter(|reported| *reported >= accepted);
    observed
        .into_iter()
        .chain(printed)
        .filter_map(|seconds| {
            TimeDelta::try_seconds(seconds).and_then(|d| accepted.checked_add_signed(d))
        })
        .chain(reported)
        .min()
}

pub(super) fn next_review(case: &Case, now: DateTime<FixedOffset>) -> Option<String> {
    case.record["freezes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| {
            if row["kind"] != "TEMPORARY"
                || !matches!(row["status"].as_str(), Some("ACTIVE" | "UNDER_REVIEW"))
            {
                return None;
            }
            let minutes = row["rule_minutes"]
                .as_u64()
                .and_then(|value| u32::try_from(value).ok());
            let regular = now + TimeDelta::minutes(2);
            let mut targets = [None; 2];
            targets[0] =
                credible_expiry(row, minutes).map(|expiry| expiry - TimeDelta::minutes(11));
            targets[1] = minutes.and_then(|minutes| {
                let accepted = parse_time(row["at"].as_str()?).ok()?;
                Some(accepted + TimeDelta::seconds(i64::from(minutes) * 30))
            });
            // Keep reviewing even when a receipt or duration is unavailable.
            Some(
                targets
                    .into_iter()
                    .flatten()
                    .filter(|target| *target > now)
                    .fold(regular, |at, target| at.min(target)),
            )
        })
        .min()
        .map(|at| at.to_rfc3339())
}

pub(super) fn earlier_deal(
    case: &Case,
    bank: &str,
    account: &str,
    history: &AccountTransfers,
) -> bool {
    let edges = case.record["money"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|edge| {
            edge["to_bank"] == bank && edge["to"] == account && edge["uncertain"] != true
        });
    edges.into_iter().any(|edge| {
        let arrival = edge["at"].as_str().and_then(|at| parse_time(at).ok());
        history.transfers.iter().any(|row| {
            (edge["ref"] == row.reference && row.dealt_before == Some(true))
                || (row.other_bank == edge["from_bank"]
                    && row.other.as_deref() == edge["from"].as_str()
                    && parse_time(&row.at)
                        .ok()
                        .zip(arrival)
                        .is_some_and(|(at, arrival)| at < arrival))
        })
    })
}

pub(super) fn same_hold(row: &Value, current: &Account, freeze: &Freeze) -> bool {
    if !matches!(freeze.status.as_str(), "ACTIVE" | "UNDER_REVIEW")
        || !matches!(row["status"].as_str(), Some("ACTIVE" | "UNDER_REVIEW"))
        || row["id"] != freeze.freeze_id
        || row["account"] != freeze.account_id
        || row["bank"] != current.bank
        || row["kind"] != freeze.kind
        || row["amount"] != freeze.amount
        || row["basis"].as_str() != freeze.basis.as_deref()
    {
        return false;
    }
    matches!(&current.view, AccountView::Full { freezes, .. } if freezes.iter().any(|item|
        item.freeze_id == freeze.freeze_id && item.account_id == freeze.account_id && item.status == freeze.status
        && item.kind == freeze.kind && item.amount == freeze.amount && item.basis == freeze.basis))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escalation_requires_a_current_judgment_or_a_safe_undo_path() {
        let mut assessment = Assessment {
            bank: "SYN".into(),
            account: "A".into(),
            key: "verified".into(),
            tier: independent(64, false, Some(500), 1, false),
            model_involved: false,
            model_checked: false,
            decision_involved: false,
            sol_asked: false,
            decision_fallback: false,
            independent_signals: 1,
        };
        assert_eq!(assessment.tier, AssessmentTier::Suspected);
        assert!(can_freeze(&assessment, true, true, false, false));
        assert!(!can_freeze(&assessment, false, false, false, false));
        assert!(!can_confirm(&assessment, true, false));
        assessment.model_involved = true;
        assert!(can_freeze(&assessment, false, true, false, false));
        assert!(can_freeze(&assessment, false, false, false, false));
        assert!(can_confirm(&assessment, false, false));
        assert!(!can_confirm(&assessment, true, true));
        assessment.decision_involved = true;
        assert!(!can_confirm(&assessment, true, true));
        assessment.sol_asked = true;
        assert!(can_confirm(&assessment, false, true));
        assert!(can_freeze(&assessment, false, false, false, true));
        assessment.independent_signals = 0;
        assert!(!can_confirm(&assessment, true, true));
        assessment.independent_signals = 2;
        assessment.model_involved = false;
        assert!(can_confirm(&assessment, true, true));
        assert!(!can_confirm(&assessment, false, true));
        assert!(!can_confirm(&assessment, true, false));
        assert!(!can_freeze(&assessment, false, false, true, false));
        assessment.model_checked = true;
        assert!(can_confirm(&assessment, true, false));
        assert!(can_freeze(&assessment, false, true, true, false));
        assert!(can_freeze(&assessment, false, false, true, false));
        assert!(!can_freeze(&assessment, false, false, false, false));
        assert!(!can_confirm(&assessment, false, false));
        assert!(!can_freeze(&assessment, false, true, false, false));
        assessment.independent_signals = 1;
        assert!(!can_freeze(&assessment, false, false, true, false));
        assessment.independent_signals = 2;
        assessment.tier = AssessmentTier::Honest;
        assessment.model_involved = true;
        assert!(!can_freeze(&assessment, false, false, true, false));
        assert!(!can_confirm(&assessment, true, true));
        assert!(!can_confirm(&assessment, true, false));
        assert!(!can_freeze(&assessment, false, true, true, true));
        assert!(!can_freeze(&assessment, true, true, true, true));
    }

    #[test]
    fn upstream_involvement_counts_separately_from_unusual_credit() {
        let risk = RiskAssessment {
            route: Route::Uncertain,
            reasons: vec!["one credit exceeded the documented bank range"],
            uncertainty: vec![],
            evidence: vec![],
            documents: vec![],
            first_credit_at: None,
            last_debit_at: None,
            received_taka: 100,
            onward_taka: 0,
            rapid_taka: 0,
            rapid_share_percent: 0,
            simultaneous_taka: 0,
            prior_relationship_days: 0,
            prior_deal_hint: false,
            new_sender_count: 1,
            prior_active_months: 0,
            median_monthly_in: None,
            usual_bank_max: Some(50),
            account_age_days: Some(500),
            sim_change_minutes: None,
            shared_phone_count: 0,
            linked_source_accounts: 1,
            prior_pass_through: vec![],
            dormant_outlier: false,
        };
        assert_eq!(independent_signals(&risk, false, false), 1);
        assert_eq!(independent_signals(&risk, false, true), 2);
    }

    #[test]
    fn recent_source_sim_change_is_corroboration_without_a_stated_amount() {
        assert_eq!(
            independent(0, false, Some(500), 1, false),
            AssessmentTier::Uncertain
        );
        assert_eq!(
            independent(0, false, Some(500), 1, true),
            AssessmentTier::Suspected
        );
    }
}
