#![allow(dead_code)]

#[path = "../src"]
mod product {
    pub mod ai;
    pub mod assistance;
    pub mod city;
    pub mod intake;
}
use product::{ai, assistance, city, intake};

use assistance::{ReleaseDecision, ReleaseInput, ReleaseReason, release_check, release_target};
use chrono::DateTime;
use city::{Account, AccountTransfers, AccountView, Freeze};
use serde_json::json;

#[tokio::test]
async fn missing_model_abstains_without_reaching_the_database() {
    let pool = sqlx::postgres::PgPoolOptions::new()
        .connect_lazy("postgresql://127.0.0.1:1/fixture")
        .unwrap();
    let result = assistance::question(
        &pool,
        None,
        ai::BudgetScope {
            caller: "fixture",
            run: "fixture",
        },
        "FIXTURE",
        "When does the desk open?",
        ai::Language::Banglish,
        &[],
    )
    .await;
    assert!(result.uncertain);
    assert!(result.value.contains("Bank-er"));
    assert!(result.usage.is_none());
}

#[test]
fn release_fails_closed_on_unverified_or_conflicting_evidence() {
    let mut freeze: Freeze = serde_json::from_value(json!({
        "freeze_id": "fixture-freeze", "account_id": "fixture-account", "amount": 123,
        "kind": "PERMANENT", "basis": "fixture-rule", "status": "ACTIVE"
    }))
    .unwrap();
    let mut account: Account = serde_json::from_value(json!({
        "account_id": "fixture-account", "bank": "SYNTHETIC", "type": "TEST", "opened": "2025-02-01",
        "monthly": [], "view": "FULL", "customer_id": "fixture-owner", "owner": "", "phone": "",
        "sim_changed": "2025-04-19T12:00:00Z", "balance": 0, "freezes": [&freeze]
    })).unwrap();
    let mut history: AccountTransfers = serde_json::from_value(json!({
        "account_id": "fixture-account", "transfers": [{
            "ref": "fixture-transfer", "at": "2025-04-20T10:00:00Z", "dir": "OUT",
            "amount": 123, "other_bank": "SYNTHETIC", "other": "fixture-counterparty"
        }]
    }))
    .unwrap();
    fn check(
        account: &Account,
        freeze: &Freeze,
        history: &AccountTransfers,
        customer_id: &str,
        answer: Option<&str>,
        sent: bool,
        code: bool,
        correction: bool,
        rule: bool,
    ) -> (ReleaseDecision, ReleaseReason) {
        release_check(ReleaseInput {
            customer_id,
            account,
            freeze,
            history: Some(history),
            now: DateTime::parse_from_rfc3339("2025-04-20T12:00:00Z").unwrap(),
            code_sent: sent,
            code_matches: code,
            recent_answer: answer,
            correction_supports_release: correction,
            bank_permits_release: rule,
        })
    }
    fn evaluate(
        account: &Account,
        freeze: &Freeze,
        history: &AccountTransfers,
        answer: Option<&str>,
    ) -> (ReleaseDecision, ReleaseReason) {
        check(
            account,
            freeze,
            history,
            "fixture-unverified",
            answer,
            true,
            true,
            true,
            true,
        )
    }
    use ReleaseDecision::*;
    use ReleaseReason::*;
    let proof = Some("fixture-transfer to fixture-counterparty");
    assert_eq!(
        check(
            &account,
            &freeze,
            &history,
            "fixture-owner",
            None,
            false,
            false,
            true,
            true
        ),
        (Release, Verified)
    );
    assert_eq!(
        check(
            &account,
            &freeze,
            &history,
            "fixture-owner",
            None,
            false,
            false,
            true,
            false
        ),
        (Refuse, MissingBankAuthority)
    );
    assert_eq!(
        check(
            &account,
            &freeze,
            &history,
            "fixture-owner",
            None,
            false,
            false,
            false,
            true
        ),
        (Refuse, MissingCorrection)
    );
    assert_eq!(
        check(
            &account,
            &freeze,
            &history,
            "fixture-unverified",
            None,
            false,
            false,
            true,
            true
        ),
        (SendCode, MissingCode)
    );
    assert_eq!(
        check(
            &account,
            &freeze,
            &history,
            "fixture-unverified",
            proof,
            true,
            false,
            true,
            true
        ),
        (AskCode, CodeNotVerified)
    );
    assert_eq!(
        evaluate(&account, &freeze, &history, None),
        (AskRecentActivity, MissingRecentActivity)
    );
    assert_eq!(
        evaluate(&account, &freeze, &history, Some("fixture-transfer")),
        (Refuse, RecentActivityNotVerified)
    );
    assert_eq!(
        evaluate(&account, &freeze, &history, proof),
        (Release, Verified)
    );
    assert_eq!(
        evaluate(&account, &freeze, &history, Some("fixture-counterparty")),
        (Refuse, RecentActivityNotVerified)
    );
    let AccountView::Full { sim_changed, .. } = &mut account.view else {
        unreachable!()
    };
    *sim_changed = Some("2025-04-17T11:59:00Z".into());
    assert_eq!(
        evaluate(&account, &freeze, &history, Some("fixture-transfer")),
        (Release, Verified)
    );
    history.transfers[0].at = "2025-04-19T11:59:00Z".into();
    assert_eq!(
        evaluate(&account, &freeze, &history, proof),
        (Refuse, RecentActivityNotVerified)
    );
    history.account_id = "fixture-different".into();
    assert_eq!(
        evaluate(&account, &freeze, &history, proof),
        (Refuse, RecordDisagreement)
    );
    freeze.amount += 1;
    assert_eq!(
        check(
            &account,
            &freeze,
            &history,
            "fixture-owner",
            None,
            false,
            false,
            true,
            true
        ),
        (Refuse, RecordDisagreement)
    );
}

#[test]
fn target_requires_a_unique_live_exact_match() {
    let make = |id, state| {
        serde_json::from_value::<Freeze>(json!({
            "freeze_id": id, "account_id": "fixture-account", "amount": 123,
            "kind": "PERMANENT", "basis": "fixture-rule", "status": state
        }))
        .unwrap()
    };
    let mut freezes = vec![make("fixture-one", "ACTIVE"), make("fixture-two", "LAPSED")];
    assert!(release_target("refund", &freezes).is_none());
    assert!(release_target("fixture-one-suffix", &freezes).is_none());
    assert_eq!(
        release_target("fixture-account", &freezes)
            .unwrap()
            .freeze_id,
        "fixture-one"
    );
    freezes[1].status = "UNDER_REVIEW".into();
    assert!(release_target("fixture-account", &freezes).is_none());
    assert_eq!(
        release_target("fixture-account fixture-one", &freezes)
            .unwrap()
            .freeze_id,
        "fixture-one"
    );
}
