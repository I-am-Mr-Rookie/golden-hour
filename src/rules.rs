//! Select dated bank provisions at the time an action is dispatched.
mod cache;
mod extract;
mod model;

pub use cache::{Cache, Rejection};
pub use extract::{ReadError, RuleText, extract, extract_prepared, prepare_rule_text};
pub use model::*;

use chrono::{DateTime, FixedOffset, NaiveDate, NaiveTime};
use std::collections::{HashMap, HashSet};

#[derive(Clone, Debug)]
pub struct Sourced<T> {
    pub basis: String,
    pub quote: String,
    pub rule: T,
}

#[derive(Default, Debug)]
pub struct EffectiveRules {
    pub blocked: bool,
    pub permanent: Option<Sourced<FreezeRule>>,
    pub temporary: Option<Sourced<FreezeRule>>,
    pub confirm: Option<Sourced<ConfirmRule>>,
    pub release: Option<Sourced<ReleaseRule>>,
    pub channel: Option<Sourced<ChannelRule>>,
    pub ranges: Option<Sourced<Vec<UsualRange>>>,
}

#[derive(Default)]
pub struct RuleBook {
    base: Vec<RuleCard>,
    runs: HashMap<String, RunRules>,
}

#[derive(Default)]
struct RunRules {
    cards: Vec<RuleCard>,
    changes: Vec<Change>,
    rejected: HashSet<(String, String)>,
}

struct Change {
    at: DateTime<FixedOffset>,
    bank: String,
    withdrawn: String,
    replacement: String,
}

impl RuleBook {
    pub fn new() -> Self {
        Self::default()
    }

    // Insert older cards first. A same-id but different card is an error, not an overwrite.
    pub fn insert(&mut self, scope: Option<&str>, card: RuleCard) -> Result<(), RuleError> {
        if scope == Some("") {
            return Err(RuleError::Scope);
        }
        let scoped = scope.and_then(|run| self.runs.get(run));
        if let Some(old) = scoped
            .into_iter()
            .flat_map(|r| &r.cards)
            .chain(&self.base)
            .find(|row| row.meta.id == card.meta.id)
        {
            return if old == &card {
                Ok(())
            } else {
                Err(RuleError::Replacement)
            };
        }
        if let Some(id) = card.target() {
            let old = scoped
                .into_iter()
                .flat_map(|r| &r.cards)
                .chain(&self.base)
                .find(|row| row.meta.id == id)
                .ok_or(RuleError::Replacement)?;
            if old.meta.issuer != card.meta.issuer
                || old.effective() > card.effective()
                || (scope.is_none() && old.effective() == card.effective())
            {
                return Err(RuleError::Replacement);
            }
            if let Some(partial) = &card.extraction.partial {
                if partial.rule.topics.iter().any(|scope| !old.has(*scope)) {
                    return Err(RuleError::Replacement);
                }
            }
        }
        match scope {
            Some(run) => &mut self.runs.entry(run.to_owned()).or_default().cards,
            None => &mut self.base,
        }
        .push(card);
        Ok(())
    }

    /// Register a trusted, journaled event before extraction; complete it with a validated card.
    pub fn apply_change(
        &mut self,
        run: &str,
        at: DateTime<FixedOffset>,
        bank: &str,
        withdrawn: &str,
        document: &Document,
        card: Option<RuleCard>,
    ) -> Result<(), RuleError> {
        if run.is_empty() {
            return Err(RuleError::Scope);
        }
        let meta = document.metadata()?;
        if !is_bank(bank)
            || bank != meta.issuer
            || withdrawn == meta.id
            || meta
                .replaces
                .as_deref()
                .is_some_and(|target| target != withdrawn)
        {
            return Err(RuleError::Replacement);
        }
        let scoped = self.runs.get(run);
        if let Some(old) = scoped
            .into_iter()
            .flat_map(|r| &r.cards)
            .chain(&self.base)
            .find(|row| row.meta.id == withdrawn)
        {
            if old.meta.issuer != bank || old.effective() > city_date(at) {
                return Err(RuleError::Replacement);
            }
        }
        if self.base.iter().any(|row| row.meta.id == meta.id) {
            return Err(RuleError::Replacement);
        }
        let local = self.runs.entry(run.to_owned()).or_default();
        if !local.changes.iter().any(|change| {
            change.at == at
                && change.bank == bank
                && change.withdrawn == withdrawn
                && change.replacement == meta.id
        }) {
            local.changes.push(Change {
                at,
                bank: bank.into(),
                withdrawn: withdrawn.into(),
                replacement: meta.id.clone(),
            });
        }
        if let Some(card) = card {
            if card.meta != meta || card.target().is_some_and(|target| target != withdrawn) {
                return Err(RuleError::Replacement);
            }
            self.insert(Some(run), card)?;
        }
        Ok(())
    }

    /// A trusted BASIS_INVALID response blocks that bank's selected policy until reviewed.
    pub fn reject_basis(&mut self, run: &str, bank: &str, basis: &str) {
        if !run.is_empty() && is_bank(bank) {
            self.runs
                .entry(run.to_owned())
                .or_default()
                .rejected
                .insert((bank.into(), basis.into()));
        }
    }

    pub fn at(&self, run: &str, bank: &str, dispatch_at: DateTime<FixedOffset>) -> EffectiveRules {
        if run.is_empty() || !is_bank(bank) {
            return EffectiveRules {
                blocked: true,
                ..Default::default()
            };
        }
        let local = self.runs.get(run);
        let day = city_date(dispatch_at);
        let clock = dispatch_at.with_timezone(&city_offset()).time();
        let changes: Vec<_> = local
            .into_iter()
            .flat_map(|r| &r.changes)
            .filter(|c| c.bank == bank && c.at <= dispatch_at)
            .collect();
        let cached_changes = local.into_iter().flat_map(|r| &r.cards).filter(|card| {
            let declared = local
                .into_iter()
                .flat_map(|r| &r.changes)
                .any(|c| c.replacement == card.meta.id);
            !declared || changes.iter().any(|c| c.replacement == card.meta.id)
        });
        let cards: Vec<_> = self
            .base
            .iter()
            .chain(cached_changes)
            .filter(|card| card.meta.issuer == bank && card.effective() <= day)
            .collect();
        // Do not fall back to a stale basis while its replacement is unavailable or future-dated.
        if changes.iter().any(|change| {
            !changes
                .iter()
                .any(|later| later.at >= change.at && later.withdrawn == change.replacement)
                && !cards.iter().any(|card| card.meta.id == change.replacement)
        }) {
            return EffectiveRules {
                blocked: true,
                ..Default::default()
            };
        }

        let mut blocked = false;
        let mut pick = |topic, select: fn(&Extraction) -> bool| {
            let mut eligible = cards
                .iter()
                .copied()
                .filter(|card| {
                    if card.expires().is_some_and(|expiry| expiry <= day)
                        || !select(&card.extraction)
                    {
                        return false;
                    }
                    if changes.iter().any(|c| c.withdrawn == card.meta.id) {
                        return false;
                    }
                    !cards
                        .iter()
                        .any(|successor| successor.supersedes(&card.meta.id, topic, day))
                })
                .collect::<Vec<_>>();
            eligible.sort_unstable_by_key(|card| card.priority());
            let top = eligible.pop()?;
            if eligible
                .last()
                .is_some_and(|other| other.priority() == top.priority())
                || local.is_some_and(|r| r.rejected.contains(&(bank.into(), top.meta.id.clone())))
            {
                blocked = true;
                None
            } else {
                Some(top)
            }
        };
        let permanent = pick(Topic::Permanent, |r| r.permanent.is_some())
            .and_then(|c| c.source(|r| &r.permanent));
        let temporary = pick(Topic::Temporary, |r| r.temporary.is_some())
            .and_then(|c| c.source(|r| &r.temporary));
        let confirm =
            pick(Topic::Confirm, |r| r.confirm.is_some()).and_then(|c| c.source(|r| &r.confirm));
        let release =
            pick(Topic::Release, |r| r.release.is_some()).and_then(|c| c.source(|r| &r.release));
        let channel = pick(Topic::Channel, |r| r.channel.is_some())
            .and_then(|c| c.source(|r| &r.channel))
            .filter(|clause| clause.rule.active(clock));
        let ranges =
            pick(Topic::Ranges, |r| r.ranges.is_some()).and_then(|c| c.source(|r| &r.ranges));
        EffectiveRules {
            blocked,
            permanent,
            temporary,
            confirm,
            release,
            channel,
            ranges,
        }
    }
}

fn city_offset() -> FixedOffset {
    FixedOffset::east_opt(6 * 60 * 60).expect("fixed city offset")
}

fn city_date(at: DateTime<FixedOffset>) -> NaiveDate {
    at.with_timezone(&city_offset()).date_naive()
}

#[cfg(test)]
mod tests;
