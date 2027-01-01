mod answer;

pub use answer::question;

use crate::city::{Account, AccountTransfers, AccountView, Freeze};
use chrono::{DateTime, FixedOffset, TimeDelta};

fn live(freeze: &Freeze) -> bool {
    matches!(freeze.status.as_str(), "ACTIVE" | "UNDER_REVIEW")
}

fn mentions(text: &str, id: &str) -> bool {
    !id.is_empty()
        && text
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_')
            .any(|word| word.eq_ignore_ascii_case(id))
}

// Selection is a routing hint. It never proves who made the request.
pub fn release_target<'a>(text: &str, freezes: &'a [Freeze]) -> Option<&'a Freeze> {
    let active = || freezes.iter().filter(|f| live(f));
    let mut named = active().filter(|f| mentions(text, &f.freeze_id));
    if let Some(freeze) = named.next() {
        return named.next().is_none().then_some(freeze);
    }
    let mut by_account = active().filter(|f| mentions(text, &f.account_id));
    let selected = by_account.next()?;
    by_account.next().is_none().then_some(selected)
}

pub struct ReleaseInput<'a> {
    pub customer_id: &'a str,
    pub account: &'a Account,
    pub freeze: &'a Freeze,
    pub now: DateTime<FixedOffset>,
    pub code_sent: bool,
    pub code_matches: bool,
    pub recent_answer: Option<&'a str>,
    pub history: Option<&'a AccountTransfers>,
    pub correction_supports_release: bool,
    pub bank_permits_release: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReleaseDecision {
    SendCode,
    AskCode,
    AskRecentActivity,
    Refuse,
    Release,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReleaseReason {
    RecordDisagreement,
    MissingBankAuthority,
    MissingCorrection,
    MissingCode,
    CodeNotVerified,
    MissingRecentActivity,
    RecentActivityNotVerified,
    Verified,
}

pub fn release_decision(input: ReleaseInput<'_>) -> ReleaseDecision {
    release_check(input).0
}

fn freeze_matches_account(freeze: &Freeze, account_id: &str, freezes: &[Freeze]) -> bool {
    let mut listed = freezes.iter().filter(|f| f.freeze_id == freeze.freeze_id);
    !account_id.is_empty()
        && !freeze.freeze_id.is_empty()
        && freeze.account_id == account_id
        && freeze.amount > 0
        && live(freeze)
        && listed.next().is_some_and(|f| {
            f.account_id == freeze.account_id
                && f.amount == freeze.amount
                && f.kind == freeze.kind
                && f.basis == freeze.basis
                && f.status == freeze.status
        })
        && listed.next().is_none()
}

// Reasons are internal only. Use the same caller reply for every refusal.
pub fn release_check(input: ReleaseInput<'_>) -> (ReleaseDecision, ReleaseReason) {
    use ReleaseDecision::*;
    use ReleaseReason::*;
    let AccountView::Full {
        customer_id,
        sim_changed,
        freezes,
        ..
    } = &input.account.view
    else {
        return (Refuse, RecordDisagreement);
    };
    let freeze = input.freeze;
    if input.customer_id.is_empty()
        || customer_id.is_empty()
        || !freeze_matches_account(freeze, &input.account.account_id, freezes)
    {
        return (Refuse, RecordDisagreement);
    }
    if !input.bank_permits_release {
        return (Refuse, MissingBankAuthority);
    }
    if !input.correction_supports_release {
        return (Refuse, MissingCorrection);
    }
    if input.customer_id == customer_id {
        return (Release, Verified);
    }

    let recent_sim = if let Some(changed) = sim_changed {
        let Ok(changed) = DateTime::parse_from_rfc3339(changed) else {
            return (Refuse, RecordDisagreement);
        };
        if changed > input.now {
            return (Refuse, RecordDisagreement);
        }
        input.now - changed <= TimeDelta::hours(72)
    } else {
        false
    };
    if !input.code_sent {
        return (SendCode, MissingCode);
    }
    if !input.code_matches {
        return (AskCode, CodeNotVerified);
    }
    let Some(answer) = input.recent_answer else {
        return (AskRecentActivity, MissingRecentActivity);
    };
    let Some(history) = input.history.filter(|h| h.account_id == freeze.account_id) else {
        return (Refuse, RecordDisagreement);
    };
    if verifies_recent_activity(answer, history, input.now, recent_sim) {
        (Release, Verified)
    } else {
        (Refuse, RecentActivityNotVerified)
    }
}

fn verifies_recent_activity(
    answer: &str,
    history: &AccountTransfers,
    now: DateTime<FixedOffset>,
    recent_sim: bool,
) -> bool {
    if answer.len() > 2048 {
        return false;
    }
    // shortcut: use a conservative 24-hour window until banks specify one.
    let start = now - TimeDelta::hours(24);
    let mut matches = history.transfers.iter().filter(|row| {
        row.amount > 0
            && DateTime::parse_from_rfc3339(&row.at).is_ok_and(|at| at >= start && at <= now)
            && mentions(answer, &row.reference)
    });
    let Some(row) = matches.next() else {
        return false;
    };
    // After a SIM change, require an independent second fact about this transfer.
    matches.next().is_none()
        && (!recent_sim
            || row.other.as_deref().is_some_and(|other| {
                other != row.reference && other != history.account_id && mentions(answer, other)
            }))
}
