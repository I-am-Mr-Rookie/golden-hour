use super::{Assessment, AssessmentTier, Case};
use crate::{
    city::{Account, AccountTransfers, AccountView, Freeze},
    runtime::parse_time,
    trace::{AccountTrace, RiskAssessment, Route},
};
use chrono::{DateTime, FixedOffset, TimeDelta};
use serde_json::Value;

pub(super) fn tier(row: &AccountTrace, current: &Account, source_sim: bool) -> AssessmentTier {
    let risk = &row.risk;
    let business = is_business(current);
    if risk.route == Route::Honest || risk.prior_relationship_days > 0 || risk.prior_deal_hint {
        return AssessmentTier::Honest;
    }
    // No observed earlier dealings is not the same as a verified history with none.
    if business
        || !matches!(current.view, AccountView::Full { .. })
        || risk.new_sender_count == 0
        || risk.uncertainty.iter().any(|reason| {
            matches!(
                *reason,
                "history does not establish coverage from the first credit"
                    | "a prior hop mixes funds or lacks detail"
                    | "same-time transfers have no verified order"
            )
        })
    {
        return AssessmentTier::Uncertain;
    }
    if risk.route == Route::Involved {
        return AssessmentTier::Involved;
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

pub(super) fn can_freeze(
    assessment: &Assessment,
    temporary: bool,
    has_temporary_rule: bool,
) -> bool {
    match assessment.tier {
        AssessmentTier::Involved => true,
        AssessmentTier::Suspected => {
            temporary
                || assessment.model_involved
                    && (!has_temporary_rule || assessment.independent_signals >= 2)
        }
        AssessmentTier::Uncertain | AssessmentTier::Honest => false,
    }
}

pub(super) fn can_confirm(assessment: &Assessment) -> bool {
    assessment.independent_signals >= 2
        && matches!(
            assessment.tier,
            AssessmentTier::Involved | AssessmentTier::Suspected
        )
}

pub(super) fn independent_signals(risk: &RiskAssessment, source_sim: bool) -> u8 {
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
        risk.rapid_share_percent >= 50,
        concentrated_recent_inflow,
        risk.linked_source_accounts > 1,
        source_sim,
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
    // Receipts can lapse sooner than the document duration; never plan around more than 20 minutes.
    let fallback = accepted.checked_add_signed(TimeDelta::minutes(i64::from(
        rule_minutes.unwrap_or(20).min(20),
    )))?;
    let reported = row["expires_at"]
        .as_str()
        .and_then(|at| parse_time(at).ok())
        .filter(|reported| *reported >= accepted);
    Some(reported.map_or(fallback, |reported| reported.min(fallback)))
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
            let expiry = credible_expiry(
                row,
                row["rule_minutes"]
                    .as_u64()
                    .and_then(|minutes| u32::try_from(minutes).ok()),
            )?;
            // Keep reviewing until City reports a result, including when a deadline estimate was early.
            let target = expiry - TimeDelta::minutes(11);
            let regular = now + TimeDelta::minutes(2);
            Some(if now < target {
                regular.min(target)
            } else {
                regular
            })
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
    fn temporary_suspicion_never_falls_through_to_permanent() {
        let mut assessment = Assessment {
            bank: "SYN".into(),
            account: "A".into(),
            key: "verified".into(),
            tier: independent(64, false, Some(500), 1, false),
            model_involved: false,
            independent_signals: 1,
        };
        assert_eq!(assessment.tier, AssessmentTier::Suspected);
        assert!(can_freeze(&assessment, true, true));
        assert!(!can_freeze(&assessment, false, false));
        assessment.model_involved = true;
        assert!(!can_freeze(&assessment, false, true));
        assert!(can_freeze(&assessment, false, false));
        assert!(!can_confirm(&assessment));
        assessment.independent_signals = 2;
        assert!(can_confirm(&assessment));
        assert!(can_freeze(&assessment, false, true));
        assessment.tier = AssessmentTier::Honest;
        assert!(!can_confirm(&assessment));
        assert!(!can_freeze(&assessment, true, true));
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
