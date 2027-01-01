use serde_json::{Value, json};

use super::*;

const NOW: &str = "2037-07-19T15:27:00+06:00";

fn key(account: &str) -> AccountKey {
    AccountKey {
        bank: bank(account).into(),
        account: account.into(),
    }
}

fn bank(account: &str) -> &str {
    if account == "CASH" {
        "CASH"
    } else if account.starts_with('Z') {
        "BETA"
    } else {
        "ALPHA"
    }
}

fn account(account: &str, customer: &str, kind: &str, limited: bool) -> Account {
    serde_json::from_value(json!({
        "account_id": account, "bank": bank(account), "type": kind,
        "view": if limited { "LIMITED" } else { "FULL" }, "opened": "2036-11-02",
        "monthly": [
            {"month":"2037-05","in":882,"out":889,"count":17},
            {"month":"2037-06","in":911,"out":855,"count":14},
            {"month":"2037-07","in":19,"out":7,"count":2}
        ],
        "customer_id": customer, "phone": "sensitive-value-that-must-not-escape",
        "owner": "private-owner", "sim_changed": null,
    }))
    .unwrap()
}

fn transfer(reference: &str, from: &str, to: &str, amount: u64, minute: u8) -> Transfer {
    serde_json::from_value(json!({
        "ref": reference, "at": format!("2037-07-19T15:{minute:02}:00+06:00"),
        "from_account": from, "from_bank": bank(from), "to_account": to, "to_bank": bank(to),
        "amount": amount, "memo": "private-memo",
    }))
    .unwrap()
}

fn claim(state: &mut TraceState, reference: &str, from: &str, to: &str, amount: u64, minute: u8) {
    state
        .add_claim(
            Claim {
                ref_id: reference.into(),
                customer_id: "claimant".into(),
                from: key(from),
                to: Some(key(to)),
                amount: Some(amount),
            },
            transfer(reference, from, to, amount, minute),
            &account(from, "claimant", "PERSONAL", false),
        )
        .unwrap();
}

fn history(state: &mut TraceState, account: &str, rows: Vec<Value>) {
    let data = serde_json::from_value(json!({"account_id": account, "transfers": rows})).unwrap();
    state.observe_history(key(account), data).unwrap();
}

fn observe(state: &mut TraceState, reference: &str, from: &str, to: &str, amount: u64, minute: u8) {
    state
        .observe_transfer(transfer(reference, from, to, amount, minute))
        .unwrap();
}

fn profile(state: &mut TraceState, id: &str, kind: &str) {
    state.observe_account(account(id, id, kind, false)).unwrap();
    history(state, id, vec![]);
}

#[test]
fn staggered_cash_outs_from_distinct_senders_produce_separate_proof() {
    let mut s = TraceState::default();
    claim(&mut s, "root", "SRC", "TARGET", 740, 25);
    profile(&mut s, "TARGET", "PERSONAL");
    observe(&mut s, "credit-a", "GIVER-A", "TARGET", 380, 1);
    observe(&mut s, "cash-a", "TARGET", "CASH", 340, 8);
    observe(&mut s, "credit-b", "GIVER-B", "TARGET", 510, 10);
    observe(&mut s, "cash-b", "TARGET", "CASH", 455, 22);
    let result = s.snapshot(NOW).unwrap();
    let risk = &result.cases[0]
        .accounts
        .iter()
        .find(|a| a.key == key("TARGET"))
        .unwrap()
        .risk;
    assert_eq!(risk.prior_pass_through.len(), 2);
    assert_eq!(risk.prior_pass_through[1].debit_ref, "cash-b");
}

#[test]
fn gift_pooling_and_one_salary_cashout_are_not_repeated_pass_through() {
    for (credits, cash) in [(3, 700), (1, 400)] {
        let mut s = TraceState::default();
        claim(&mut s, "root", "SRC", "TARGET", 510, 25);
        profile(&mut s, "TARGET", "PERSONAL");
        for i in 0..credits {
            observe(
                &mut s,
                &format!("gift-{i}"),
                &format!("SENDER-{i}"),
                "TARGET",
                400,
                i + 1,
            );
        }
        observe(&mut s, "pooled-payment", "TARGET", "CASH", cash, 9);
        let result = s.snapshot(NOW).unwrap();
        let risk = &result.cases[0]
            .accounts
            .iter()
            .find(|a| a.key == key("TARGET"))
            .unwrap()
            .risk;
        assert!(risk.prior_pass_through.len() < 2);
    }
}

fn retained(case: &CaseTrace, account: &str) -> u64 {
    case.accounts
        .iter()
        .find(|a| a.key == key(account))
        .map_or(0, |a| a.retained)
}

fn conserved(case: &CaseTrace) {
    let holding = case
        .accounts
        .iter()
        .map(|a| u128::from(a.retained))
        .sum::<u128>();
    assert_eq!(
        holding
            + u128::from(case.cash_out)
            + u128::from(case.returned)
            + u128::from(case.unresolved)
            + u128::from(case.overlap),
        u128::from(case.stolen)
    );
}

#[test]
fn split_reconvergence_duplicate_and_cycle_conserve_by_transfer() {
    let mut s = TraceState::default();
    claim(&mut s, "root-a", "SRC", "START", 113, 1);
    observe(&mut s, "first-join", "LEFT", "JOIN", 23, 4);
    observe(&mut s, "right-split", "START", "ZRIGHT", 71, 3);
    observe(&mut s, "left-split", "START", "LEFT", 39, 2);
    observe(&mut s, "second-join", "ZRIGHT", "JOIN", 43, 5);
    observe(&mut s, "second-join", "ZRIGHT", "JOIN", 43, 5);
    observe(&mut s, "loop", "JOIN", "START", 61, 6);
    observe(&mut s, "after-loop", "START", "CASH", 75, 7);
    let snapshot = s.snapshot(NOW).unwrap();
    let case = &snapshot.cases[0];
    assert_eq!(case.money.iter().filter(|e| e.ref_id == "loop").count(), 1);
    assert_eq!(
        case.money
            .iter()
            .find(|e| e.ref_id == "right-split")
            .unwrap()
            .to_bank,
        "BETA"
    );
    assert_eq!(case.cash_out, 64);
    assert_eq!(retained(case, "JOIN"), 5);
    assert_eq!(retained(case, "LEFT"), 16);
    assert_eq!(retained(case, "ZRIGHT"), 28);
    conserved(case);
}

#[test]
fn reversal_is_terminal_even_if_original_source_spends_again() {
    let mut s = TraceState::default();
    claim(&mut s, "root-return", "SRC", "MID", 83, 2);
    profile(&mut s, "MID", "PERSONAL");
    observe(&mut s, "return", "MID", "SRC", 59, 4);
    observe(&mut s, "later", "SRC", "SHOP", 79, 6);
    let case = s.snapshot(NOW).unwrap().cases.remove(0);
    assert_eq!((case.returned, retained(&case, "MID")), (59, 24));
    assert!(!case.money.iter().any(|e| e.ref_id == "later"));
    conserved(&case);
}

#[test]
fn a_wrong_transfer_or_owner_never_starts_a_case() {
    let mut s = TraceState::default();
    let source = account("SRC", "claimant", "PERSONAL", false);
    let alleged = |customer_id: &str, amount: u64| Claim {
        ref_id: "root-wrong".into(),
        customer_id: customer_id.into(),
        from: key("SRC"),
        to: Some(key("DST")),
        amount: Some(amount),
    };
    assert_eq!(
        s.add_claim(
            alleged("someone-else", 31),
            transfer("root-wrong", "SRC", "DST", 31, 4),
            &source
        ),
        Err(TraceError::SourceNotOwned)
    );
    assert_eq!(
        s.add_claim(
            alleged("claimant", 32),
            transfer("root-wrong", "SRC", "DST", 31, 4),
            &source
        ),
        Err(TraceError::ClaimMismatch)
    );
    assert_eq!(
        s.add_claim(
            alleged("claimant", 31),
            transfer("wrong-ref", "SRC", "DST", 31, 4),
            &source
        ),
        Err(TraceError::ClaimMismatch)
    );
    assert_eq!(
        s.add_claim(
            alleged("claimant", 31),
            transfer("root-wrong", "SRC", "OTHER", 31, 4),
            &source
        ),
        Err(TraceError::ClaimMismatch)
    );
    assert!(s.snapshot(NOW).unwrap().cases.is_empty());
}

#[test]
fn limited_lookup_then_watch_resolves_a_hidden_leg_without_duplication() {
    let mut s = TraceState::default();
    claim(&mut s, "root-limited", "SRC", "ZLIMIT", 67, 1);
    s.observe_account(account("ZLIMIT", "limited", "PERSONAL", true))
        .unwrap();
    history(
        &mut s,
        "ZLIMIT",
        vec![json!({
            "ref":"hidden", "at":"2037-07-19T15:03:00+06:00", "dir":"OUT",
            "amount":47, "other_bank":"ALPHA", "dealt_before":false,
        })],
    );
    let first = s.snapshot(NOW).unwrap();
    assert_eq!(
        (
            first.cases[0].unresolved,
            retained(&first.cases[0], "ZLIMIT")
        ),
        (47, 20)
    );
    assert!(first.lookups.contains(&Lookup::Transfer {
        ref_id: "hidden".into()
    }));
    assert_eq!(first.cases[0].accounts[0].risk.route, Route::Uncertain);
    let incoming = || {
        serde_json::from_value(json!({
            "ref":"hidden", "at":"2037-07-19T09:03:00Z", "dir":"IN",
            "amount":47, "other_bank":"BETA", "other":"ZLIMIT",
        }))
        .unwrap()
    };
    s.observe_seen(key("DST"), incoming()).unwrap();
    s.observe_seen(key("DST"), incoming()).unwrap();
    let second = s.snapshot(NOW).unwrap();
    assert_eq!(
        (
            second.cases[0].unresolved,
            retained(&second.cases[0], "DST")
        ),
        (0, 47)
    );
    assert_eq!(second.cases[0].money.len(), 2);
    assert!(!second.lookups.contains(&Lookup::Transfer {
        ref_id: "hidden".into()
    }));
    assert!(second.lookups.contains(&Lookup::Watch { key: key("DST") }));
    conserved(&second.cases[0]);
}

#[test]
fn shared_capacity_and_claimed_hop_are_not_counted_twice() {
    let mut s = TraceState::default();
    claim(&mut s, "root-early", "FIRST", "MID", 47, 1);
    claim(&mut s, "root-later", "SECOND", "MID", 53, 2);
    claim(&mut s, "reported-hop", "MID", "ZEND", 61, 4);
    let snap = s.snapshot(NOW).unwrap();
    assert_eq!(
        snap.cases
            .iter()
            .filter_map(|case| case.money.iter().find(|e| e.ref_id == "reported-hop"))
            .map(|e| e.amount)
            .sum::<u64>(),
        61
    );
    assert_eq!(
        snap.cases
            .iter()
            .map(|case| retained(case, "ZEND"))
            .sum::<u64>(),
        61
    );
    assert_eq!(
        snap.cases
            .iter()
            .find(|case| case.root == "reported-hop")
            .unwrap()
            .overlap,
        61
    );
    for case in &snap.cases {
        conserved(case);
    }
}

#[test]
fn equal_time_and_future_rows_do_not_create_a_false_path() {
    let mut s = TraceState::default();
    claim(&mut s, "root-time", "SRC", "MID", 41, 5);
    observe(&mut s, "sorts-first", "MID", "ZEND", 23, 5);
    observe(&mut s, "prior", "MID", "OTHER", 89, 4);
    observe(&mut s, "future", "MID", "CASH", 89, 28);
    let case = s.snapshot(NOW).unwrap().cases.remove(0);
    assert_eq!(
        (case.unresolved, case.cash_out, retained(&case, "MID")),
        (23, 0, 18)
    );
    assert_eq!(case.money.len(), 1);
    assert_eq!(case.accounts[0].risk.simultaneous_taka, 23);
    conserved(&case);
}

#[test]
fn simultaneous_claims_reserve_possible_overlap_instead_of_double_counting() {
    let mut s = TraceState::default();
    claim(&mut s, "same-tick-b", "MID", "ZEND", 67, 5);
    claim(&mut s, "same-tick-a", "SRC", "MID", 41, 5);
    let cases = s.snapshot(NOW).unwrap().cases;
    assert_eq!(
        (
            cases[0].unresolved,
            cases[1].overlap,
            retained(&cases[1], "ZEND")
        ),
        (41, 41, 26)
    );
    assert_eq!(cases[1].accounts[0].risk.route, Route::Uncertain);
    for case in &cases {
        conserved(case);
    }
}

#[test]
fn simultaneous_competing_debits_are_never_a_certain_downstream_path() {
    let mut s = TraceState::default();
    claim(&mut s, "root-race", "SRC", "MID", 41, 1);
    profile(&mut s, "MID", "PERSONAL");
    observe(&mut s, "race-a", "MID", "ZEND", 33, 5);
    observe(&mut s, "race-b", "MID", "OTHER", 37, 5);
    let cases = s.snapshot(NOW).unwrap().cases;
    assert!(cases[0].money.iter().skip(1).all(|edge| edge.uncertain));
    conserved(&cases[0]);
}

#[test]
fn ordinary_merchant_has_prior_evidence_and_risk_output_has_no_private_fields() {
    let mut s = TraceState::default();
    claim(&mut s, "root-shop", "SRC", "SHOP", 65, 1);
    s.observe_account(account("SHOP", "shop-owner", "MERCHANT", false))
        .unwrap();
    s.observe_account(account("ZPEER", "other-owner", "PERSONAL", false))
        .unwrap();
    history(
        &mut s,
        "SHOP",
        vec![
            json!({"ref":"old-a","at":"2037-07-03T15:00:00+06:00","dir":"IN","amount":64,"other":"SRC","other_bank":"ALPHA"}),
            json!({"ref":"old-b","at":"2037-07-07T15:00:00+06:00","dir":"IN","amount":61,"other":"SRC","other_bank":"ALPHA"}),
        ],
    );
    observe(&mut s, "supplier", "SHOP", "SUPPLIER", 36, 2);
    let snap = s.snapshot(NOW).unwrap();
    let shop = snap.cases[0]
        .accounts
        .iter()
        .find(|a| a.key.account == "SHOP")
        .unwrap();
    assert_eq!(shop.risk.route, Route::Honest);
    assert_eq!(shop.risk.prior_relationship_days, 2);
    assert_eq!(shop.risk.shared_phone_count, 1);
    assert!(shop.risk.evidence.contains(&"old-b".into()));
    let output = serde_json::to_string(&snap).unwrap();
    for private in [
        "sensitive-value",
        "private-owner",
        "other-owner",
        "private-memo",
        "claimant",
    ] {
        assert!(!output.contains(private));
    }
}

#[test]
fn verified_transfer_supplies_an_omitted_amount_without_proving_involvement() {
    let mut s = TraceState::default();
    s.add_claim(
        Claim {
            ref_id: "verified".into(),
            customer_id: "owner".into(),
            from: key("SRC"),
            to: None,
            amount: None,
        },
        transfer("verified", "SRC", "MID", 963, 1),
        &account("SRC", "owner", "PERSONAL", false),
    )
    .unwrap();
    profile(&mut s, "MID", "PERSONAL");
    let initial = s.snapshot(NOW).unwrap();
    assert!(!initial.cases[0].money[0].uncertain);
    assert_eq!(initial.cases[0].accounts[0].risk.route, Route::Uncertain);
    observe(&mut s, "outflow", "MID", "CASH", 681, 3);
    let after = s.snapshot(NOW).unwrap();
    assert_eq!(after.cases[0].accounts[0].risk.route, Route::Involved);
    conserved(&after.cases[0]);
}

#[test]
fn one_signal_does_not_allow_involved_but_agreeing_signals_can() {
    let mut s = TraceState::default();
    claim(&mut s, "root-signal", "SRC", "MID", 963, 1);
    profile(&mut s, "MID", "PERSONAL");
    let initial = s.snapshot(NOW).unwrap();
    let risk = &initial.cases[0].accounts[0].risk;
    assert_eq!(risk.route, Route::Uncertain);
    assert_eq!(risk.median_monthly_in, Some(896));
    observe(&mut s, "fast", "MID", "CASH", 681, 3);
    let after = s.snapshot(NOW).unwrap();
    let risk = &after.cases[0].accounts[0].risk;
    assert_eq!((risk.route, risk.rapid_taka), (Route::Involved, 681));
    conserved(&after.cases[0]);
}

#[test]
fn conflicting_history_page_is_atomic_and_maximum_whole_amount_conserves() {
    let mut s = TraceState::default();
    claim(&mut s, "root-max", "SRC", "MID", u64::MAX, 1);
    observe(&mut s, "existing", "MID", "CASH", u64::MAX - 2, 5);
    let data = serde_json::from_value(json!({"account_id": "MID", "transfers": [
        {"ref":"new", "at":"2037-07-19T15:02:00+06:00", "dir":"OUT", "amount":7, "other":"OTHER", "other_bank":"ALPHA"},
        {"ref":"existing", "at":"2037-07-19T15:05:00+06:00", "dir":"OUT", "amount":4, "other":"CASH", "other_bank":"CASH"},
    ]})).unwrap();
    assert_eq!(
        s.observe_history(key("MID"), data),
        Err(TraceError::ConflictingObservation)
    );
    let case = s.snapshot(NOW).unwrap().cases.remove(0);
    assert_eq!(case.cash_out, u64::MAX - 2);
    assert_eq!(retained(&case, "MID"), 2);
    conserved(&case);
}

#[test]
fn graph_cut_leaves_unresolved_money_instead_of_inventing_retained_balance() {
    let mut s = TraceState::default();
    claim(&mut s, "root-bound", "SRC", "NODE-0", 17, 1);
    for n in 0..MAX_ACCOUNTS {
        let row = serde_json::from_value(json!({
            "ref": format!("synthetic-leg-{n}"),
            "at": format!("2037-07-19T15:{:02}:{:02}+06:00", 2 + n / 60, n % 60),
            "from_account": format!("NODE-{n}"), "from_bank": "ALPHA",
            "to_account": format!("NODE-{}", n + 1), "to_bank": "ALPHA", "amount": 17,
        }))
        .unwrap();
        s.observe_transfer(row).unwrap();
    }
    let case = s.snapshot(NOW).unwrap().cases.remove(0);
    assert_eq!(case.accounts.len(), MAX_ACCOUNTS);
    assert!(case.truncated);
    assert_eq!(case.unresolved, 17);
    conserved(&case);
}

#[test]
fn direct_cash_can_be_traced_but_has_no_receiver_or_watch() {
    let mut s = TraceState::default();
    let source = account("SRC", "claimant", "PERSONAL", false);
    s.add_claim(
        Claim {
            ref_id: "root-cash".into(),
            customer_id: "claimant".into(),
            from: key("SRC"),
            to: None,
            amount: Some(59),
        },
        transfer("root-cash", "SRC", "CASH", 59, 4),
        &source,
    )
    .unwrap();
    let snapshot = s.snapshot(NOW).unwrap();
    assert!(snapshot.cases[0].receiver.is_none());
    assert_eq!(snapshot.cases[0].cash_out, 59);
    assert!(snapshot.lookups.is_empty());
    conserved(&snapshot.cases[0]);
}
