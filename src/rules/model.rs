use super::{DateTime, FixedOffset, NaiveDate, NaiveTime, Sourced};
use chrono::TimeDelta;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuleError {
    Issuer,
    Document,
    Quote,
    Provision,
    Replacement,
    Scope,
    Database,
    Model,
}

impl std::fmt::Display for RuleError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "rule processing: {self:?}")
    }
}

impl std::error::Error for RuleError {}

#[derive(Clone, Debug, Deserialize)]
pub struct Document {
    pub id: String,
    pub issuer: String,
    pub title: String,
    pub issued: String,
    pub effective: String,
    pub replaces: Option<String>,
    pub body: Option<String>,
    pub attachment: Option<Attachment>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Attachment {
    pub id: String,
    pub name: String,
    pub content_type: String,
    pub url: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct DocumentMeta {
    pub id: String,
    pub issuer: String,
    pub title: String,
    pub issued: String,
    pub effective: String,
    pub replaces: Option<String>,
}

fn identifier(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 96
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

pub(super) fn is_bank(issuer: &str) -> bool {
    matches!(issuer, "BCB" | "DOEL" | "NEON" | "OHB" | "SKY")
}

pub(super) fn date(value: &str) -> Result<NaiveDate, RuleError> {
    let date = NaiveDate::parse_from_str(value, "%Y-%m-%d").map_err(|_| RuleError::Document)?;
    (date.format("%Y-%m-%d").to_string() == value)
        .then_some(date)
        .ok_or(RuleError::Document)
}

impl Document {
    pub fn metadata(&self) -> Result<DocumentMeta, RuleError> {
        if !is_bank(&self.issuer) && self.issuer != "CITY" {
            return Err(RuleError::Issuer);
        }
        if !identifier(&self.id)
            || self.title.trim().is_empty()
            || self.title.len() > 1024
            || date(&self.issued)? > date(&self.effective)?
            || self
                .replaces
                .as_ref()
                .is_some_and(|id| !identifier(id) || id == &self.id)
        {
            return Err(RuleError::Document);
        }
        match (&self.body, &self.attachment) {
            (Some(body), None) if !body.trim().is_empty() && body.len() <= MAX_TEXT => {}
            (None, Some(pdf)) if pdf.id == self.id && pdf.content_type == "application/pdf" => {}
            _ => return Err(RuleError::Document),
        }
        Ok(DocumentMeta {
            id: self.id.clone(),
            issuer: self.issuer.clone(),
            title: self.title.clone(),
            issued: self.issued.clone(),
            effective: self.effective.clone(),
            replaces: self.replaces.clone(),
        })
    }

    pub(super) fn bytes<'a>(&'a self, pdf: Option<&'a [u8]>) -> Result<&'a [u8], RuleError> {
        match (&self.body, pdf) {
            (Some(text), None) => Ok(text.as_bytes()),
            (None, Some(pdf)) if pdf.starts_with(b"%PDF-") && pdf.len() <= 8 * 1024 * 1024 => {
                Ok(pdf)
            }
            _ => Err(RuleError::Document),
        }
    }
}

pub(super) const MAX_TEXT: usize = 128 * 1024;

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Kind {
    Manual,
    Circular,
    #[default]
    Other,
}

#[derive(Clone, Copy, Debug, Deserialize, Hash, PartialEq, Eq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Topic {
    Permanent,
    Temporary,
    Confirm,
    Channel,
    Release,
    Ranges,
}

#[derive(Clone, Copy, Debug, Deserialize, Hash, PartialEq, Eq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Evidence {
    Trace,
    AccountCheck,
    Statement,
    Approval,
    PoliceReport,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Split {
    Allowed,
    OnePerCaseAccount,
    NotStated,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Quoted<T> {
    pub quote: String,
    pub rule: T,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Threshold {
    /// Literal printed amount. `inclusive` records whether equality needs this proof.
    pub above: i64,
    #[serde(default)]
    pub inclusive: bool,
    pub evidence: Evidence,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FreezeRule {
    pub evidence: Vec<Evidence>,
    pub additional: Vec<Threshold>,
    pub request_limit: Option<i64>,
    pub split: Split,
    pub minutes: Option<u32>,
    #[serde(default)]
    pub renewable: bool,
}

impl FreezeRule {
    pub fn requirements(&self, amount: i64) -> Vec<Evidence> {
        requirements(&self.evidence, &self.additional, amount)
    }

    /// Plan at most one dispatch. Recheck available balance and rule after each result.
    pub fn next_amount(&self, available: i64, already_requested: bool) -> Option<i64> {
        if available <= 0 || (already_requested && self.split == Split::OnePerCaseAccount) {
            return None;
        }
        if let Some(cap) = self.request_limit.filter(|cap| available > *cap) {
            return (self.split == Split::Allowed).then_some(cap);
        }
        Some(available)
    }

    /// Pass the bank's actual start time, not the time the HTTP request began.
    pub fn expires_at(&self, started_at: DateTime<FixedOffset>) -> Option<DateTime<FixedOffset>> {
        started_at.checked_add_signed(TimeDelta::minutes(i64::from(self.minutes?)))
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ConfirmRule {
    pub evidence: Vec<Evidence>,
    pub additional: Vec<Threshold>,
    pub before_expiry: bool,
}

impl ConfirmRule {
    pub fn requirements(&self, amount: i64) -> Vec<Evidence> {
        requirements(&self.evidence, &self.additional, amount)
    }
}

fn requirements(always: &[Evidence], bands: &[Threshold], amount: i64) -> Vec<Evidence> {
    let mut result = always.to_vec();
    for band in bands {
        if (amount > band.above || (band.inclusive && amount == band.above))
            && !result.contains(&band.evidence)
        {
            result.push(band.evidence);
        }
    }
    result
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseRule {
    pub evidence: Vec<Evidence>,
    /// Non-evidence checks must be verified by the release guard; never treat them as prose advice.
    pub conditions: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ChannelRule {
    pub name: String,
    pub from: String,
    pub until: String,
}

fn clock(value: &str) -> Result<NaiveTime, RuleError> {
    let time = NaiveTime::parse_from_str(value, "%H:%M").map_err(|_| RuleError::Provision)?;
    (time.format("%H:%M").to_string() == value)
        .then_some(time)
        .ok_or(RuleError::Provision)
}

impl ChannelRule {
    pub(super) fn active(&self, time: NaiveTime) -> bool {
        let (Ok(from), Ok(until)) = (clock(&self.from), clock(&self.until)) else {
            return false;
        };
        if from < until {
            time >= from && time < until
        } else {
            time >= from || time < until
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct UsualRange {
    pub account_type: String,
    pub monthly_received: Option<i64>,
    pub largest_payment: Option<i64>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Partial {
    pub target: String,
    pub topics: Vec<Topic>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Extraction {
    pub kind: Kind,
    pub permanent: Option<Quoted<FreezeRule>>,
    pub temporary: Option<Quoted<FreezeRule>>,
    pub confirm: Option<Quoted<ConfirmRule>>,
    pub channel: Option<Quoted<ChannelRule>>,
    pub release: Option<Quoted<ReleaseRule>>,
    pub ranges: Option<Quoted<Vec<UsualRange>>>,
    pub partial: Option<Quoted<Partial>>,
    pub expires: Option<Quoted<String>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RuleCard {
    pub(super) meta: DocumentMeta,
    pub(super) extraction: Extraction,
}

impl RuleCard {
    pub fn meta(&self) -> &DocumentMeta {
        &self.meta
    }
    pub fn extraction(&self) -> &Extraction {
        &self.extraction
    }

    pub(super) fn effective(&self) -> NaiveDate {
        date(&self.meta.effective).expect("validated date")
    }

    pub(super) fn expires(&self) -> Option<NaiveDate> {
        self.extraction
            .expires
            .as_ref()
            .and_then(|x| date(&x.rule).ok())
    }

    pub(super) fn priority(&self) -> (bool, NaiveDate) {
        (self.extraction.kind == Kind::Circular, self.effective())
    }

    pub(super) fn target(&self) -> Option<&str> {
        self.extraction
            .partial
            .as_ref()
            .map(|p| p.rule.target.as_str())
            .or(self.meta.replaces.as_deref())
    }

    pub(super) fn supersedes(&self, id: &str, topic: Topic, day: NaiveDate) -> bool {
        self.target() == Some(id)
            && self.extraction.partial.as_ref().is_none_or(|section| {
                self.expires().is_none_or(|expires| day < expires)
                    && section.rule.topics.contains(&topic)
            })
    }

    pub(super) fn has(&self, topic: Topic) -> bool {
        let x = &self.extraction;
        match topic {
            Topic::Permanent => x.permanent.is_some(),
            Topic::Temporary => x.temporary.is_some(),
            Topic::Confirm => x.confirm.is_some(),
            Topic::Channel => x.channel.is_some(),
            Topic::Release => x.release.is_some(),
            Topic::Ranges => x.ranges.is_some(),
        }
    }

    pub(super) fn source<T: Clone>(
        &self,
        get: impl FnOnce(&Extraction) -> &Option<Quoted<T>>,
    ) -> Option<Sourced<T>> {
        let selected = get(&self.extraction).as_ref()?;
        Some(Sourced {
            basis: self.meta.id.clone(),
            quote: selected.quote.clone(),
            rule: selected.rule.clone(),
        })
    }
}

fn normalized(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn unique<T: Eq + std::hash::Hash>(items: &[T]) -> bool {
    items.iter().collect::<HashSet<_>>().len() == items.len()
}

fn evidence_ok(evidence: &[Evidence], additional: &[Threshold]) -> bool {
    !evidence.is_empty()
        && unique(evidence)
        && additional.len() <= 12
        && additional
            .iter()
            .all(|band| band.above > 0 && !evidence.contains(&band.evidence))
}

fn number_in(quote: &str, value: i64) -> bool {
    let ascii: String = quote
        .chars()
        .map(|ch| {
            if ('০'..='৯').contains(&ch) {
                char::from(b'0' + (ch as u32 - '০' as u32) as u8)
            } else {
                ch
            }
        })
        .collect();
    ascii
        .split(|ch: char| !ch.is_ascii_digit() && ch != ',')
        .any(|part| part.replace(',', "").parse::<i64>() == Ok(value))
}

fn band_numbers_in(quote: &str, bands: &[Threshold]) -> bool {
    bands.iter().all(|band| number_in(quote, band.above))
}

pub fn validate(
    document: &Document,
    quote_source: &str,
    extraction: Extraction,
) -> Result<RuleCard, RuleError> {
    let meta = document.metadata()?;
    let text = document.body.as_deref().unwrap_or(quote_source);
    if text.trim().is_empty() || text.len() > MAX_TEXT {
        return Err(RuleError::Document);
    }
    let text = normalized(text);
    fn quote<T>(clause: &Option<Quoted<T>>) -> Option<&str> {
        clause.as_ref().map(|x| x.quote.as_str())
    }
    let x = &extraction;
    let policy_quotes = [
        quote(&x.permanent),
        quote(&x.temporary),
        quote(&x.confirm),
        quote(&x.channel),
        quote(&x.release),
        quote(&x.ranges),
        quote(&x.partial),
        quote(&x.expires),
    ];
    if policy_quotes.into_iter().flatten().any(|raw| {
        let q = normalized(raw);
        !(8..=6500).contains(&q.len()) || !q.chars().any(char::is_alphabetic) || !text.contains(&q)
    }) {
        return Err(RuleError::Quote);
    }
    if policy_quotes.iter().any(Option::is_some)
        && (!is_bank(&meta.issuer) || x.kind == Kind::Other)
    {
        return Err(RuleError::Provision);
    }
    for (clause, temporary) in [(&x.permanent, false), (&x.temporary, true)] {
        if let Some(clause) = clause {
            let r = &clause.rule;
            if !r.evidence.contains(&Evidence::Trace)
                || !evidence_ok(&r.evidence, &r.additional)
                || !band_numbers_in(&clause.quote, &r.additional)
                || r.request_limit
                    .is_some_and(|amount| amount <= 0 || !number_in(&clause.quote, amount))
                || r.minutes
                    .is_some_and(|minutes| !number_in(&clause.quote, i64::from(minutes)))
                || (temporary
                    && (!r
                        .minutes
                        .is_some_and(|minutes| (1..=1440).contains(&minutes))
                        || x.confirm.is_none()))
                || (!temporary && (r.minutes.is_some() || r.renewable))
            {
                return Err(RuleError::Provision);
            }
        }
    }
    if let Some(clause) = &x.confirm {
        if !evidence_ok(&clause.rule.evidence, &clause.rule.additional)
            || !band_numbers_in(&clause.quote, &clause.rule.additional)
            || (x.temporary.is_some() && !clause.rule.before_expiry)
        {
            return Err(RuleError::Provision);
        }
    }
    if let Some(clause) = &x.channel {
        let r = &clause.rule;
        if r.name != "NIGHT" || clock(&r.from)? == clock(&r.until)? {
            return Err(RuleError::Provision);
        }
    }
    if let Some(clause) = &x.release {
        let r = &clause.rule;
        if !evidence_ok(&r.evidence, &[])
            || r.conditions.len() > 8
            || r.conditions
                .iter()
                .any(|condition| condition.trim().is_empty() || condition.len() > 600)
        {
            return Err(RuleError::Provision);
        }
    }
    if let Some(clause) = &x.ranges {
        let rows = &clause.rule;
        let types: HashSet<_> = rows
            .iter()
            .map(|r| r.account_type.trim().to_lowercase())
            .collect();
        if rows.is_empty()
            || rows.len() > 24
            || types.len() != rows.len()
            || rows.iter().any(|r| {
                r.account_type.trim().is_empty()
                    || r.account_type.len() > 80
                    || r.monthly_received
                        .is_some_and(|v| v <= 0 || !number_in(&clause.quote, v))
                    || r.largest_payment
                        .is_some_and(|v| v <= 0 || !number_in(&clause.quote, v))
            })
        {
            return Err(RuleError::Provision);
        }
    }
    if let Some(clause) = &x.expires {
        if date(&clause.rule)? <= date(&meta.effective)? {
            return Err(RuleError::Provision);
        }
    }
    if let Some(clause) = &x.partial {
        let p = &clause.rule;
        if !identifier(&p.target)
            || p.target == meta.id
            || p.topics.is_empty()
            || !unique(&p.topics)
            || meta.replaces.as_ref().is_some_and(|id| id != &p.target)
        {
            return Err(RuleError::Replacement);
        }
    }
    Ok(RuleCard { meta, extraction })
}
