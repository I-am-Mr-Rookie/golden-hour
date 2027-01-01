use std::collections::{BTreeMap, BTreeSet};

use chrono::TimeDelta;
use serde::Serialize;

use super::input::{ObservedTransfer, Time};
use super::{AccountKey, TraceState, counterpart};

const RAPID_MINUTES: i64 = 5;
const ESTABLISHED_DAYS: i64 = 180;
const RECENT_ACCOUNT_DAYS: i64 = 30;
const RECENT_SIM_MINUTES: i64 = 72 * 60;
const EVIDENCE_LIMIT: usize = 24;
const PASS_THROUGH_WINDOW: TimeDelta = TimeDelta::minutes(30);
const DORMANT_WINDOW: TimeDelta = TimeDelta::days(90);

#[derive(Default)]
pub(super) struct FlowStats {
    pub(super) retained: u64,
    received: u128,
    onward: u128,
    rapid: u128,
    largest_credit: u64,
    simultaneous: u128,
    first_credit: Option<Time>,
    last_debit: Option<Time>,
    uncertain_path: bool,
    incoming: BTreeSet<String>,
    evidence: BTreeSet<String>,
}

fn record(target: &mut BTreeSet<String>, reference: &str) {
    if target.len() < EVIDENCE_LIMIT {
        target.insert(reference.to_owned());
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Route {
    Involved,
    Honest,
    Uncertain,
}

#[derive(Debug, Serialize)]
pub struct RiskAssessment {
    pub route: Route,
    pub reasons: Vec<&'static str>,
    pub uncertainty: Vec<&'static str>,
    pub evidence: Vec<String>,
    pub documents: Vec<String>,
    pub first_credit_at: Option<String>,
    pub last_debit_at: Option<String>,
    pub received_taka: u64,
    pub onward_taka: u64,
    pub rapid_taka: u64,
    pub rapid_share_percent: u8,
    pub simultaneous_taka: u64,
    pub prior_relationship_days: usize,
    pub prior_deal_hint: bool,
    pub new_sender_count: usize,
    pub prior_active_months: usize,
    pub median_monthly_in: Option<u64>,
    pub usual_bank_max: Option<u64>,
    pub account_age_days: Option<i64>,
    pub sim_change_minutes: Option<i64>,
    pub shared_phone_count: usize,
    pub linked_source_accounts: usize,
    pub prior_pass_through: Vec<PassThrough>,
    pub dormant_outlier: bool,
}

#[derive(Debug, Serialize)]
pub struct PassThrough {
    pub credit_ref: String,
    pub debit_ref: String,
}

pub(super) struct SignalContext<'a> {
    pub(super) state: &'a TraceState,
    pub(super) now: Time,
    pub(super) rows: BTreeMap<AccountKey, Vec<&'a ObservedTransfer>>,
    pub(super) links: BTreeMap<AccountKey, BTreeSet<AccountKey>>,
}

impl FlowStats {
    pub(super) fn received(&mut self, row: &ObservedTransfer, amount: u64, uncertain: bool) {
        self.received += u128::from(amount);
        self.first_credit = Some(self.first_credit.map_or(row.at, |at| at.min(row.at)));
        self.largest_credit = self.largest_credit.max(row.amount);
        self.uncertain_path |= uncertain;
        record(&mut self.incoming, &row.reference);
        record(&mut self.evidence, &row.reference);
    }

    pub(super) fn sent(&mut self, row: &ObservedTransfer, amount: u64, arrived: Time) {
        self.onward += u128::from(amount);
        if (row.at - arrived).num_seconds() <= RAPID_MINUTES * 60 {
            self.rapid += u128::from(amount);
        }
        self.last_debit = Some(row.at);
        record(&mut self.evidence, &row.reference);
    }

    pub(super) fn unordered(&mut self, reference: &str, amount: u64) {
        self.simultaneous += u128::from(amount);
        record(&mut self.evidence, reference);
    }

    pub(super) fn assess(
        &self,
        context: &SignalContext<'_>,
        key: &AccountKey,
        exact: bool,
        incomplete_case: bool,
    ) -> RiskAssessment {
        let state = context.state;
        let now = context.now;
        let account = state.accounts.get(key);
        let full = account.is_some_and(super::Account::full);
        let coverage = self.first_credit.is_some_and(|at| state.covers(key, at));
        let age = account.and_then(|a| a.age_days(now));
        let sim = account.and_then(|a| a.sim_change_minutes(now));
        let kind = account.map(|a| a.kind.to_ascii_uppercase());
        let bank_range = kind.and_then(|kind| state.bank_ranges.get(&(key.bank.clone(), kind)));
        let shared = account.map_or(0, |a| {
            state
                .accounts
                .iter()
                .filter(|(other, b)| *other != key && a.shares_phone(b))
                .count()
        });
        let mut evidence = self.evidence.clone();
        evidence.insert(key.account.clone());
        let history = self.history(context, key, &mut evidence);

        let mut months = BTreeMap::new();
        let current_month = now.format("%Y-%m").to_string();
        if let Some(account) = account {
            for month in &account.monthly {
                if month.month.len() == 7 && month.month < current_month && month.count > 0 {
                    months.insert(&month.month, month);
                }
            }
        }
        let mut past: Vec<_> = months.values().map(|month| month.incoming).collect();
        past.sort_unstable();
        let median = past.get(past.len() / 2).map(|&high| {
            let low = past[(past.len() - 1) / 2];
            low + (high - low) / 2
        });
        let ordinary_two_way = months
            .values()
            .filter(|m| {
                let incoming = u128::from(m.incoming);
                let outgoing = u128::from(m.outgoing);
                outgoing > 0 && incoming > 0 && incoming <= 2 * outgoing && outgoing <= 2 * incoming
            })
            .count()
            >= 2;
        let over_own_range =
            past.len() >= 2 && median.is_some_and(|m| m > 0 && self.largest_credit > m);
        let over_bank_range = bank_range.is_some_and(|(max, _)| self.largest_credit > *max);
        let ordinary_credit =
            median.is_some_and(|m| m > 0 && self.largest_credit <= m) && !over_bank_range;
        let rapid_majority = self.received > 0 && self.rapid * 2 >= self.received;
        let linked = context.links.get(key).map_or(0, BTreeSet::len);
        let new_account = age.is_some_and(|days| days <= RECENT_ACCOUNT_DAYS);
        let recent_sim = sim.is_some_and(|minutes| minutes < RECENT_SIM_MINUTES);
        let business = account.is_some_and(super::Account::business);
        let established = age.is_some_and(|days| days >= ESTABLISHED_DAYS) && past.len() >= 2;
        let rows = context.rows.get(key).map_or(&[][..], Vec::as_slice);
        let prior_pass_through =
            if full && !business && !history.prior_deal_hint && history.new_senders > 0 {
                self.first_credit
                    .map_or_else(Vec::new, |credit| pass_through(state, key, rows, credit))
            } else {
                Vec::new()
            };
        let dormant_outlier = full
            && !business
            && history.new_senders > 0
            && !history.prior_deal_hint
            && age.is_some_and(|days| days >= ESTABLISHED_DAYS)
            && prior_pass_through.is_empty()
            && self.first_credit.is_some_and(|credit| {
                let lower = credit - DORMANT_WINDOW;
                state.covers(key, lower)
                    && !rows.iter().any(|row| row.at >= lower && row.at < credit)
            })
            && median.is_some_and(|normal| {
                u128::from(self.largest_credit) >= 3 * u128::from(normal.max(1))
            })
            && over_bank_range
            && over_own_range;

        let mut reasons = Vec::new();
        if rapid_majority {
            reasons.push("at least half of attributed money left within five minutes");
        }
        if over_own_range {
            reasons.push("one credit exceeded the median full month's incoming total");
        }
        if over_bank_range {
            reasons.push("one credit exceeded the documented bank range");
        }
        if new_account {
            reasons.push("account opened within thirty days");
        }
        if history.new_senders > 0 {
            reasons.push("no earlier payment from an observed sender");
        }
        if recent_sim {
            reasons.push("recent SIM change; this alone is not proof");
        }
        if shared > 0 {
            reasons
                .push("a phone is shared with another observed customer; this alone is not proof");
        }
        if linked > 1 {
            reasons.push("verified claims from different source accounts share this receiver");
        }
        if history.prior_days >= 2 {
            reasons.push("same counterparty transferred money on separate earlier days");
        }
        if history.prior_deal_hint {
            reasons.push("bank reported that a sender had dealt with this account before");
        }
        if ordinary_two_way {
            reasons.push("monthly totals show regular two-way activity");
        }
        if prior_pass_through.len() >= 2 {
            reasons.push("distinct new senders had separate earlier credits mostly paid out within thirty minutes");
        }
        if dormant_outlier {
            reasons.push("dormant account received a new credit far above its own and the bank's usual range");
        }

        let mut uncertainty = Vec::new();
        if !full {
            uncertainty.push("full account data unavailable");
        }
        if !coverage {
            uncertainty.push("history does not establish coverage from the first credit");
        }
        if self.uncertain_path {
            uncertainty.push("a prior hop mixes funds or lacks detail");
        }
        if self.simultaneous != 0 {
            uncertainty.push("same-time transfers have no verified order");
        }
        if incomplete_case {
            uncertainty.push("part of the case is unresolved or overlaps another claim");
        }
        if business && history.prior_days < 2 {
            uncertainty.push("business flow may be ordinary; prior relationship not established");
        }

        // A known merchant or agent needs protection, not a cash-out threshold alone.
        let protected = full
            && business
            && established
            && ordinary_credit
            && (history.prior_days >= 2 || ordinary_two_way && history.prior_days >= 1);
        let unusual_volume = over_own_range || over_bank_range;
        let route = if protected {
            reasons.push("established business with ordinary volume and prior payments");
            Route::Honest
        } else if uncertainty.is_empty()
            && !business
            && history.prior_days == 0
            && !history.prior_deal_hint
            && (rapid_majority
                && (unusual_volume || linked > 1 || new_account && history.new_senders > 0)
                || unusual_volume && history.new_senders > 0 && (linked > 1 || new_account))
        {
            Route::Involved
        } else {
            if uncertainty.is_empty() {
                uncertainty.push("no independent corroboration for a clear decision");
            }
            Route::Uncertain
        };

        if !exact {
            uncertainty.push("amount verified from the transfer, not supplied by the caller");
        }

        fn display_amount(amount: u128) -> u64 {
            u64::try_from(amount).unwrap_or(u64::MAX)
        }
        RiskAssessment {
            route,
            reasons,
            uncertainty,
            evidence: evidence.into_iter().collect(),
            documents: bank_range.map(|(_, doc)| doc.clone()).into_iter().collect(),
            first_credit_at: self.first_credit.map(|at| at.to_rfc3339()),
            last_debit_at: self.last_debit.map(|at| at.to_rfc3339()),
            received_taka: display_amount(self.received),
            onward_taka: display_amount(self.onward),
            rapid_taka: display_amount(self.rapid),
            rapid_share_percent: (self.rapid * 100).checked_div(self.received).unwrap_or(0) as u8,
            simultaneous_taka: display_amount(self.simultaneous),
            prior_relationship_days: history.prior_days,
            prior_deal_hint: history.prior_deal_hint,
            new_sender_count: history.new_senders,
            prior_active_months: past.len(),
            median_monthly_in: median,
            usual_bank_max: bank_range.map(|(max, _)| *max),
            account_age_days: age,
            sim_change_minutes: sim,
            shared_phone_count: shared,
            linked_source_accounts: linked,
            prior_pass_through,
            dormant_outlier,
        }
    }

    fn history(
        &self,
        context: &SignalContext<'_>,
        key: &AccountKey,
        evidence: &mut BTreeSet<String>,
    ) -> HistorySignals {
        let mut days = BTreeSet::new();
        let mut new_senders = BTreeSet::new();
        let mut prior_deal_hint = false;
        let Some(credit) = self.first_credit else {
            return HistorySignals::default();
        };
        let state = context.state;
        let full_history = state.accounts.get(key).is_some_and(super::Account::full)
            && state.histories.get(key).is_some_and(|h| !h.capped);
        let rows = context.rows.get(key).map_or(&[][..], Vec::as_slice);

        for reference in &self.incoming {
            let Some(row) = state.transfers.get(reference) else {
                continue;
            };
            let Some(sender) = row.from.key() else {
                continue;
            };
            let hint = state
                .dealt_before
                .get(&(key.clone(), reference.clone()))
                .copied();
            let mut prior = false;
            for earlier in rows.iter().take_while(|earlier| earlier.at < credit) {
                if counterpart(earlier, key)
                    .and_then(|side| side.key())
                    .as_ref()
                    == Some(&sender)
                {
                    prior = true;
                    if (credit - earlier.at).num_hours() >= 24 {
                        days.insert((sender.clone(), earlier.at.date_naive()));
                    }
                    record(evidence, &earlier.reference);
                }
            }
            if hint == Some(true) {
                // A limited hint is not a dated payment or proof of ordinary trading.
                prior_deal_hint = true;
            } else if !prior && (hint == Some(false) || full_history) {
                new_senders.insert(sender);
            }
        }
        let mut per_sender = BTreeMap::<AccountKey, usize>::new();
        for (sender, _) in days {
            *per_sender.entry(sender).or_default() += 1;
        }
        HistorySignals {
            prior_days: per_sender.values().copied().max().unwrap_or_default(),
            new_senders: new_senders.len(),
            prior_deal_hint,
        }
    }
}

fn pass_through(
    state: &TraceState,
    key: &AccountKey,
    rows: &[&ObservedTransfer],
    root: Time,
) -> Vec<PassThrough> {
    if !state.covers(key, root - TimeDelta::days(1)) {
        return Vec::new();
    }
    let mut seen = BTreeSet::new();
    let mut exits = BTreeSet::new();
    let mut evidence = Vec::new();
    let mut pending = None::<(&ObservedTransfer, AccountKey)>;
    for (index, &row) in rows.iter().enumerate().take_while(|(_, row)| row.at < root) {
        let own_credit = row.to.key().as_ref() == Some(key);
        let simultaneous = index > 0 && rows[index - 1].at == row.at
            || rows.get(index + 1).is_some_and(|next| next.at == row.at);
        if own_credit {
            let sender = row.from.key();
            let new = sender
                .as_ref()
                .is_some_and(|sender| sender != key && !seen.contains(sender))
                && state
                    .dealt_before
                    .get(&(key.clone(), row.reference.clone()))
                    != Some(&true);
            pending = if new && !simultaneous && root - row.at <= TimeDelta::days(1) {
                sender.clone().map(|sender| (row, sender))
            } else {
                None
            };
            seen.extend(sender);
        } else if let Some(receiver) = row.to.key() {
            seen.insert(receiver);
        }
        if simultaneous {
            pending = None;
        }
        if own_credit || simultaneous {
            continue;
        }
        let Some((credit, sender)) = pending.take() else {
            continue;
        };
        if row.at - credit.at > PASS_THROUGH_WINDOW
            || u128::from(row.amount) * 5 < u128::from(credit.amount) * 4
            || u128::from(row.amount) * 5 > u128::from(credit.amount) * 6
        {
            continue;
        }
        // A pooled payout, refund, or repeated payment to the same recipient is not a second cycle.
        if !row.to.cash()
            && row.to.key().is_none_or(|receiver| {
                receiver == sender
                    || receiver == *key
                    || !state
                        .accounts
                        .get(&receiver)
                        .is_some_and(|account| account.full() && !account.business())
                    || !exits.insert(receiver)
            })
        {
            continue;
        }
        evidence.push(PassThrough {
            credit_ref: credit.reference.clone(),
            debit_ref: row.reference.clone(),
        });
        if evidence.len() == 4 {
            break;
        }
    }
    evidence
}

#[derive(Default)]
struct HistorySignals {
    prior_days: usize,
    new_senders: usize,
    prior_deal_hint: bool,
}
