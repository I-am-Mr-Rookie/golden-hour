use super::{Assessment, AssessmentTier, Case};
use crate::{
    city::{Account, AccountTransfers, AccountView, Freeze},
    runtime::parse_time,
    trace::{AccountTrace, Route},
};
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
        AssessmentTier::Suspected => temporary || !has_temporary_rule && assessment.model_involved,
        AssessmentTier::Uncertain | AssessmentTier::Honest => false,
    }
}

pub(super) fn can_confirm(assessment: &Assessment) -> bool {
    assessment.tier == AssessmentTier::Involved
        || assessment.tier == AssessmentTier::Suspected && assessment.model_involved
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
    if freeze.status != "ACTIVE"
        || row["status"] != "ACTIVE"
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
        };
        assert_eq!(assessment.tier, AssessmentTier::Suspected);
        assert!(can_freeze(&assessment, true, true));
        assert!(!can_freeze(&assessment, false, false));
        assessment.model_involved = true;
        assert!(!can_freeze(&assessment, false, true));
        assert!(can_freeze(&assessment, false, false));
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
