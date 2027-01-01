//! A run-local view of where the reported money could be. No network or bank actions.

mod input;
mod signals;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;

pub use input::{Account, AccountKey, AccountTransfer, AccountTransfers, Claim, Transfer};
use input::{ObservedTransfer, Side, Time, parse_time, valid_id};
use serde::Serialize;
use signals::{FlowStats, SignalContext};
pub use signals::{RiskAssessment, Route};

const MAX_ACCOUNTS: usize = 128;
const MAX_TRANSFERS: usize = 8_192;
const MAX_ROOTS: usize = 64;
const MAX_EDGES: usize = 1_024; // Per root, not per snapshot.
const HISTORY_LIMIT: usize = 200;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TraceError {
    InvalidObservation,
    ConflictingObservation,
    ClaimMismatch,
    SourceNotOwned,
    Limit,
    Arithmetic,
}

impl fmt::Display for TraceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidObservation => "invalid trace observation",
            Self::ConflictingObservation => "bank observations disagree",
            Self::ClaimMismatch => "claim and transfer do not match",
            Self::SourceNotOwned => "source ownership not verified",
            Self::Limit => "trace input limit reached",
            Self::Arithmetic => "trace arithmetic exceeded a bound",
        })
    }
}

impl std::error::Error for TraceError {}

#[derive(Default)]
pub struct TraceState {
    accounts: BTreeMap<AccountKey, Account>,
    transfers: BTreeMap<String, ObservedTransfer>,
    histories: BTreeMap<AccountKey, History>,
    dealt_before: BTreeMap<(AccountKey, String), bool>,
    roots: BTreeMap<String, bool>, // A caller-supplied exact amount was verified.
    bank_ranges: BTreeMap<(String, String), (u64, String)>,
}

struct History {
    oldest: Option<Time>,
    capped: bool,
}

impl TraceState {
    pub fn add_claim(
        &mut self,
        claim: Claim,
        transfer: Transfer,
        source: &Account,
    ) -> Result<(), TraceError> {
        let row = ObservedTransfer::full(transfer)?;
        if claim.ref_id != row.reference
            || row.from.key().as_ref() != Some(&claim.from)
            || row.to.key().as_ref() == Some(&claim.from)
            || claim
                .to
                .as_ref()
                .is_some_and(|key| Some(key) != row.to.key().as_ref())
            || claim.amount.is_some_and(|amount| amount != row.amount)
        {
            return Err(TraceError::ClaimMismatch);
        }
        if !source.valid() || source.key() != claim.from || !source.owned_by(&claim.customer_id) {
            return Err(TraceError::SourceNotOwned);
        }
        if self.roots.len() == MAX_ROOTS && !self.roots.contains_key(&claim.ref_id) {
            return Err(TraceError::Limit);
        }
        self.insert_transfer(row)?;
        let exact = self.roots.entry(claim.ref_id).or_default();
        *exact |= claim.amount.is_some();
        Ok(())
    }

    pub fn observe_account(&mut self, account: Account) -> Result<(), TraceError> {
        if !account.valid() {
            return Err(TraceError::InvalidObservation);
        }
        let key = account.key();
        if self.accounts.len() == MAX_ACCOUNTS && !self.accounts.contains_key(&key) {
            return Err(TraceError::Limit);
        }
        if account.full() || !self.accounts.get(&key).is_some_and(Account::full) {
            self.accounts.insert(key, account);
        }
        Ok(())
    }

    pub fn observe_bank_range(
        &mut self,
        bank: String,
        account_type: String,
        usual_in_max: u64,
        document_id: String,
    ) -> Result<(), TraceError> {
        if !valid_id(&bank)
            || !valid_id(&document_id)
            || account_type.is_empty()
            || account_type.len() > 128
            || usual_in_max == 0
        {
            return Err(TraceError::InvalidObservation);
        }
        let key = (bank, account_type.to_ascii_uppercase());
        if self.bank_ranges.len() == MAX_ACCOUNTS && !self.bank_ranges.contains_key(&key) {
            return Err(TraceError::Limit);
        }
        self.bank_ranges.insert(key, (usual_in_max, document_id));
        Ok(())
    }

    pub fn observe_transfer(&mut self, transfer: Transfer) -> Result<(), TraceError> {
        self.insert_transfer(ObservedTransfer::full(transfer)?)
    }

    pub fn observe_seen(
        &mut self,
        key: AccountKey,
        transfer: AccountTransfer,
    ) -> Result<(), TraceError> {
        let hint = transfer.dealt_before;
        let reference = transfer.reference.clone();
        self.insert_transfer(ObservedTransfer::perspective(&key, transfer)?)?;
        self.deal_hint(key, reference, hint);
        Ok(())
    }

    pub fn observe_history(
        &mut self,
        key: AccountKey,
        page: AccountTransfers,
    ) -> Result<(), TraceError> {
        if !key.valid() || page.account_id != key.account || page.transfers.len() > HISTORY_LIMIT {
            return Err(TraceError::InvalidObservation);
        }
        if self.histories.len() == MAX_ACCOUNTS && !self.histories.contains_key(&key) {
            return Err(TraceError::Limit);
        }
        let capped = page.transfers.len() == HISTORY_LIMIT;
        let mut oldest = None;
        let mut batch = BTreeMap::<String, ObservedTransfer>::new();
        let mut hints = Vec::new();
        for entry in page.transfers {
            let hint = entry.dealt_before;
            let mut row = ObservedTransfer::perspective(&key, entry)?;
            oldest = Some(oldest.map_or(row.at, |at: Time| at.min(row.at)));
            if let Some(hint) = hint {
                hints.push((row.reference.clone(), hint));
            }
            if let Some(prior) = batch
                .get(&row.reference)
                .or_else(|| self.transfers.get(&row.reference))
            {
                row = prior.combined(&row)?;
            }
            batch.insert(row.reference.clone(), row);
        }
        let added = batch
            .keys()
            .filter(|ref_id| !self.transfers.contains_key(*ref_id))
            .count();
        if self.transfers.len() + added > MAX_TRANSFERS {
            return Err(TraceError::Limit);
        }
        self.transfers.extend(batch);
        for (reference, hint) in hints {
            self.deal_hint(key.clone(), reference, Some(hint));
        }
        self.histories.insert(key, History { oldest, capped });
        Ok(())
    }

    fn deal_hint(&mut self, key: AccountKey, reference: String, hint: Option<bool>) {
        if let Some(hint) = hint {
            // If sources disagree, the indication of prior dealings is the safer one.
            let prior = self.dealt_before.entry((key, reference)).or_default();
            *prior |= hint;
        }
    }

    fn insert_transfer(&mut self, mut row: ObservedTransfer) -> Result<(), TraceError> {
        if let Some(prior) = self.transfers.get(&row.reference) {
            row = prior.combined(&row)?;
        } else if self.transfers.len() == MAX_TRANSFERS {
            return Err(TraceError::Limit);
        }
        self.transfers.insert(row.reference.clone(), row);
        Ok(())
    }

    fn covers(&self, key: &AccountKey, from: Time) -> bool {
        self.histories.get(key).is_some_and(|h| {
            if h.capped || !self.accounts.get(key).is_some_and(Account::full) {
                h.oldest.is_some_and(|at| at < from)
            } else {
                true
            }
        })
    }

    pub fn snapshot(&self, as_of: &str) -> Result<TraceSnapshot, TraceError> {
        let now = parse_time(as_of)?;
        let mut ledger = Ledger::default();
        let mut rows: Vec<_> = self
            .transfers
            .values()
            .filter(|row| row.at <= now)
            .collect();
        rows.sort_unstable_by(|a, b| (a.at, &a.reference).cmp(&(b.at, &b.reference)));
        // Bank timestamps have no authoritative order within an equal-time batch.
        for batch in rows.chunk_by(|a, b| a.at == b.at) {
            ledger.batch(self, batch)?;
        }
        ledger.finish(self, now, &rows)
    }
}

#[derive(Debug, Serialize)]
pub struct TraceSnapshot {
    pub cases: Vec<CaseTrace>,
    pub lookups: Vec<Lookup>,
}

#[derive(Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(tag = "kind", rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Lookup {
    Account {
        key: AccountKey,
    },
    History {
        key: AccountKey,
    },
    Transfer {
        #[serde(rename = "ref")]
        ref_id: String,
    },
    Watch {
        key: AccountKey,
    },
}

#[derive(Debug, Serialize)]
pub struct CaseTrace {
    pub root: String,
    pub receiver: Option<AccountKey>,
    pub stolen: u64,
    pub cash_out: u64,
    /// Attributed back to the source account, not an API-confirmed reimbursement.
    pub returned: u64,
    pub unresolved: u64,
    pub overlap: u64,
    pub truncated: bool,
    pub money: Vec<MoneyEdge>,
    pub accounts: Vec<AccountTrace>,
}

#[derive(Debug, Serialize)]
pub struct MoneyEdge {
    pub from: String,
    pub to: Option<String>,
    pub from_bank: String,
    pub to_bank: String,
    pub amount: u64,
    pub at: String,
    #[serde(rename = "ref")]
    pub ref_id: String,
    pub uncertain: bool,
}

#[derive(Debug, Serialize)]
pub struct AccountTrace {
    pub key: AccountKey,
    /// Possible retained amount, not a bank balance or freeze authorization.
    pub retained: u64,
    pub risk: RiskAssessment,
}

#[derive(Default)]
struct Ledger {
    cases: BTreeMap<String, WorkingCase>,
    holdings: BTreeMap<AccountKey, VecDeque<Lot>>,
    lookups: BTreeSet<Lookup>,
}

struct WorkingCase {
    trace: CaseTrace,
    source: AccountKey,
    exact: bool,
    stats: BTreeMap<AccountKey, FlowStats>,
}

#[derive(Clone)]
struct Lot {
    root: String,
    amount: u64,
    arrived: Time,
    uncertain: bool,
}

fn add(value: &mut u64, amount: u64) -> Result<(), TraceError> {
    *value = value.checked_add(amount).ok_or(TraceError::Arithmetic)?;
    Ok(())
}

impl Ledger {
    fn batch(&mut self, state: &TraceState, rows: &[&ObservedTransfer]) -> Result<(), TraceError> {
        let mut arrivals = BTreeMap::<AccountKey, VecDeque<Lot>>::new();
        let mut spare_out = BTreeMap::<AccountKey, Vec<(&str, u64)>>::new();
        let mut seeds = Vec::new();
        let mut debits = BTreeMap::<AccountKey, (usize, u128)>::new();
        for row in rows {
            if let Some(from) = row
                .from
                .key()
                .filter(|key| Some(key) != row.to.key().as_ref())
            {
                let (count, total) = debits.entry(from).or_default();
                *count += 1;
                *total += u128::from(row.amount);
            }
        }
        let ambiguous_debits: BTreeSet<_> = debits
            .into_iter()
            .filter_map(|(key, (count, total))| {
                let queue = self.holdings.get(&key)?;
                let available: u128 = queue.iter().map(|lot| u128::from(lot.amount)).sum();
                let mixed = queue
                    .front()
                    .is_some_and(|first| queue.iter().any(|lot| lot.root != first.root));
                (mixed || count > 1 && total > available).then_some(key)
            })
            .collect();
        for row in rows {
            let Some(from) = row.from.key() else { continue };
            if row.to.key().as_ref() == Some(&from) {
                continue;
            }
            let mut room = row.amount;
            if let Some(mut queue) = self.holdings.remove(&from) {
                while room > 0 {
                    let Some(mut lot) = queue.pop_front() else {
                        break;
                    };
                    let used = room.min(lot.amount);
                    room -= used;
                    lot.amount -= used;
                    let uncertain = lot.uncertain
                        || !state.covers(&from, lot.arrived)
                        || state.accounts.get(&from).is_some_and(Account::business)
                        || ambiguous_debits.contains(&from);
                    let case = self
                        .cases
                        .get_mut(&lot.root)
                        .ok_or(TraceError::Arithmetic)?;
                    case.stats
                        .entry(from.clone())
                        .or_default()
                        .sent(row, used, lot.arrived);
                    self.credit(
                        row,
                        Lot {
                            amount: used,
                            uncertain,
                            ..lot.clone()
                        },
                        &mut arrivals,
                    )?;
                    if lot.amount > 0 {
                        queue.push_front(lot);
                    }
                }
                if !queue.is_empty() {
                    self.holdings.insert(from.clone(), queue);
                }
            }
            if let Some(exact) = state.roots.get(&row.reference) {
                let root = row.reference.clone();
                self.cases.insert(
                    root.clone(),
                    WorkingCase {
                        trace: CaseTrace {
                            root: root.clone(),
                            receiver: row.to.key(),
                            stolen: row.amount,
                            cash_out: 0,
                            returned: 0,
                            unresolved: 0,
                            overlap: row.amount - room,
                            truncated: false,
                            money: Vec::new(),
                            accounts: Vec::new(),
                        },
                        source: from.clone(),
                        exact: *exact,
                        stats: BTreeMap::new(),
                    },
                );
                if room > 0 {
                    seeds.push((
                        *row,
                        from,
                        Lot {
                            root,
                            amount: room,
                            arrived: row.at,
                            // The bank verified the transfer and its owner, even without a quoted amount.
                            uncertain: false,
                        },
                    ));
                }
            } else if room > 0 {
                spare_out
                    .entry(from)
                    .or_default()
                    .push((&row.reference, room));
            }
        }

        // An outgoing claim may itself be using a same-time credit. Count only
        // its independent remainder; reserve the possible overlap without guessing.
        let mut possible: BTreeMap<_, u128> = arrivals
            .iter()
            .map(|(key, queue)| {
                (
                    key.clone(),
                    queue.iter().map(|lot| u128::from(lot.amount)).sum(),
                )
            })
            .collect();
        for (row, _, lot) in &seeds {
            if let Some(to) = row.to.key() {
                *possible.entry(to).or_default() += u128::from(lot.amount);
            }
        }
        for (row, from, mut lot) in seeds {
            if let Some(room) = possible.get_mut(&from) {
                let overlap = u128::from(lot.amount).min(*room) as u64;
                if overlap > 0 {
                    *room -= u128::from(overlap);
                    lot.amount -= overlap;
                    lot.uncertain = true;
                    let case = self
                        .cases
                        .get_mut(&lot.root)
                        .ok_or(TraceError::Arithmetic)?;
                    add(&mut case.trace.overlap, overlap)?;
                    spare_out
                        .entry(from)
                        .or_default()
                        .push((&row.reference, overlap));
                }
            }
            if lot.amount > 0 {
                self.credit(row, lot, &mut arrivals)?;
            }
        }

        for (key, mut queue) in arrivals {
            // Do not infer that an equal-time debit happened before or after this credit.
            // Reserve only the amount the unordered debits could have consumed.
            for (reference, mut room) in spare_out.remove(&key).unwrap_or_default() {
                while room > 0 {
                    let Some(mut lot) = queue.pop_front() else {
                        break;
                    };
                    let used = room.min(lot.amount);
                    room -= used;
                    lot.amount -= used;
                    let case = self
                        .cases
                        .get_mut(&lot.root)
                        .ok_or(TraceError::Arithmetic)?;
                    add(&mut case.trace.unresolved, used)?;
                    case.stats
                        .entry(key.clone())
                        .or_default()
                        .unordered(reference, used);
                    if lot.amount > 0 {
                        lot.uncertain = true;
                        queue.push_front(lot);
                    }
                }
            }
            self.holdings.entry(key).or_default().append(&mut queue);
        }
        Ok(())
    }

    fn credit(
        &mut self,
        row: &ObservedTransfer,
        mut lot: Lot,
        arrivals: &mut BTreeMap<AccountKey, VecDeque<Lot>>,
    ) -> Result<(), TraceError> {
        let case = self
            .cases
            .get_mut(&lot.root)
            .ok_or(TraceError::Arithmetic)?;
        let receiving = row.to.key();
        let at_edge_limit = case.trace.money.len() == MAX_EDGES;
        let last = case
            .trace
            .money
            .last_mut()
            .filter(|edge| edge.ref_id == row.reference);
        if last.is_none() && at_edge_limit
            || receiving.as_ref().is_some_and(|key| {
                case.stats.len() == MAX_ACCOUNTS && !case.stats.contains_key(key)
            })
        {
            case.trace.truncated = true;
            add(&mut case.trace.unresolved, lot.amount)?;
            return Ok(());
        }
        if let Some(edge) = last {
            add(&mut edge.amount, lot.amount)?;
            edge.uncertain |= lot.uncertain;
        } else {
            case.trace.money.push(MoneyEdge {
                from: row.from.account.clone().ok_or(TraceError::Arithmetic)?,
                to: row.to.account.clone(),
                from_bank: row.from.bank.clone(),
                to_bank: row.to.bank.clone(),
                amount: lot.amount,
                at: row.at.to_rfc3339(),
                ref_id: row.reference.clone(),
                uncertain: lot.uncertain || row.to.account.is_none(),
            });
        }
        match receiving {
            Some(key) if key == case.source && !lot.uncertain => {
                add(&mut case.trace.returned, lot.amount)
            }
            Some(key) if key == case.source => add(&mut case.trace.unresolved, lot.amount),
            Some(key) => {
                case.stats
                    .entry(key.clone())
                    .or_default()
                    .received(row, lot.amount, lot.uncertain);
                lot.arrived = row.at;
                let queue = arrivals.entry(key).or_default();
                if let Some(last) = queue.back_mut().filter(|last| last.root == lot.root) {
                    add(&mut last.amount, lot.amount)?;
                    last.uncertain |= lot.uncertain;
                } else {
                    queue.push_back(lot);
                }
                Ok(())
            }
            None if row.to.cash() => add(&mut case.trace.cash_out, lot.amount),
            None => {
                add(&mut case.trace.unresolved, lot.amount)?;
                self.lookups.insert(Lookup::Transfer {
                    ref_id: row.reference.clone(),
                });
                Ok(())
            }
        }
    }

    fn finish(
        mut self,
        state: &TraceState,
        now: Time,
        rows: &[&ObservedTransfer],
    ) -> Result<TraceSnapshot, TraceError> {
        for (key, queue) in self.holdings {
            if queue.is_empty() {
                continue;
            }
            self.lookups.insert(Lookup::Watch { key: key.clone() });
            for lot in queue {
                let stats = self
                    .cases
                    .get_mut(&lot.root)
                    .and_then(|case| case.stats.get_mut(&key))
                    .ok_or(TraceError::Arithmetic)?;
                add(&mut stats.retained, lot.amount)?;
            }
        }
        let mut context = SignalContext {
            state,
            now,
            rows: BTreeMap::new(),
            links: BTreeMap::new(),
        };
        for case in self.cases.values() {
            if let Some(key) = case.trace.receiver.as_ref() {
                context
                    .links
                    .entry(key.clone())
                    .or_default()
                    .insert(case.source.clone());
            }
            for key in case.stats.keys() {
                context.rows.entry(key.clone()).or_default();
            }
        }
        for row in rows {
            for key in [row.from.key(), row.to.key()].into_iter().flatten() {
                if let Some(history) = context.rows.get_mut(&key) {
                    history.push(row);
                }
            }
        }
        let mut cases = Vec::new();
        for (_, mut case) in self.cases {
            for (key, stats) in case.stats {
                if !state.accounts.contains_key(&key) {
                    self.lookups.insert(Lookup::Account { key: key.clone() });
                }
                if !state.histories.contains_key(&key) {
                    self.lookups.insert(Lookup::History { key: key.clone() });
                }
                let risk = stats.assess(
                    &context,
                    &key,
                    case.exact,
                    case.trace.overlap != 0 || case.trace.unresolved != 0,
                );
                case.trace.accounts.push(AccountTrace {
                    key,
                    retained: stats.retained,
                    risk,
                });
            }
            let total = case
                .trace
                .accounts
                .iter()
                .map(|a| a.retained)
                .chain([
                    case.trace.cash_out,
                    case.trace.returned,
                    case.trace.unresolved,
                    case.trace.overlap,
                ])
                .try_fold(0u64, |a, b| a.checked_add(b))
                .ok_or(TraceError::Arithmetic)?;
            if total != case.trace.stolen {
                return Err(TraceError::Arithmetic);
            }
            cases.push(case.trace);
        }
        Ok(TraceSnapshot {
            cases,
            lookups: self.lookups.into_iter().collect(),
        })
    }
}

// The output keeps the verified bank but not any raw private bank fields.
fn counterpart(row: &ObservedTransfer, key: &AccountKey) -> Option<Side> {
    if row.from.key().as_ref() == Some(key) {
        Some(row.to.clone())
    } else if row.to.key().as_ref() == Some(key) {
        Some(row.from.clone())
    } else {
        None
    }
}
