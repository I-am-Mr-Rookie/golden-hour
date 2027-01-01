use chrono::{DateTime, FixedOffset, NaiveDate};
use serde::{Deserialize, Serialize};

use super::TraceError;

pub(super) type Time = DateTime<FixedOffset>;

pub(super) fn parse_time(value: &str) -> Result<Time, TraceError> {
    DateTime::parse_from_rfc3339(value).map_err(|_| TraceError::InvalidObservation)
}

pub(super) fn valid_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':'))
}

#[derive(Clone, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
pub struct AccountKey {
    pub bank: String,
    pub account: String,
}

impl AccountKey {
    pub(super) fn valid(&self) -> bool {
        self.bank != "CASH"
            && self.account != "CASH"
            && valid_id(&self.bank)
            && valid_id(&self.account)
    }
}

pub struct Claim {
    pub ref_id: String,
    pub customer_id: String,
    pub from: AccountKey,
    pub to: Option<AccountKey>,
    pub amount: Option<u64>,
}

#[derive(Deserialize)]
pub struct Transfer {
    #[serde(rename = "ref")]
    reference: String,
    at: String,
    amount: u64,
    from_account: String,
    from_bank: String,
    to_account: String,
    to_bank: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "UPPERCASE")]
enum Direction {
    In,
    Out,
}

#[derive(Deserialize)]
pub struct AccountTransfer {
    #[serde(rename = "ref")]
    pub(super) reference: String,
    at: String,
    dir: Direction,
    amount: u64,
    other_bank: String,
    other: Option<String>,
    pub(super) dealt_before: Option<bool>,
}

#[derive(Deserialize)]
pub struct AccountTransfers {
    pub(super) account_id: String,
    pub(super) transfers: Vec<AccountTransfer>,
}

#[derive(Clone, Copy, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "UPPERCASE")]
enum View {
    Full,
    Limited,
}

#[derive(Deserialize)]
pub struct Account {
    account_id: String,
    bank: String,
    view: View,
    #[serde(rename = "type")]
    pub(super) kind: String,
    opened: String,
    pub(super) monthly: Vec<Month>,
    customer_id: Option<String>,
    phone: Option<String>,
    sim_changed: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct Month {
    pub(super) month: String,
    #[serde(rename = "in")]
    pub(super) incoming: u64,
    #[serde(rename = "out")]
    pub(super) outgoing: u64,
    pub(super) count: u64,
}

impl Account {
    pub fn key(&self) -> AccountKey {
        AccountKey {
            bank: self.bank.clone(),
            account: self.account_id.clone(),
        }
    }

    pub(super) fn valid(&self) -> bool {
        self.key().valid()
            && self.kind.len() <= 128
            && self.monthly.len() <= 7
            && NaiveDate::parse_from_str(&self.opened, "%Y-%m-%d").is_ok()
            && self.phone.as_ref().is_none_or(|value| value.len() <= 64)
            && self
                .sim_changed
                .as_ref()
                .is_none_or(|value| value.len() <= 64)
            && self
                .customer_id
                .as_ref()
                .is_none_or(|value| valid_id(value))
    }

    pub(super) fn full(&self) -> bool {
        self.view == View::Full
    }

    pub(super) fn owned_by(&self, customer: &str) -> bool {
        self.full() && valid_id(customer) && self.customer_id.as_deref() == Some(customer)
    }

    pub(super) fn shares_phone(&self, other: &Self) -> bool {
        let Some(phone) = self.phone.as_ref().filter(|p| !p.is_empty()) else {
            return false;
        };
        self.full()
            && other.full()
            && self.customer_id.is_some()
            && other.customer_id.is_some()
            && self.customer_id != other.customer_id
            && other.phone.as_ref() == Some(phone)
    }

    pub(super) fn age_days(&self, at: Time) -> Option<i64> {
        let opened = NaiveDate::parse_from_str(&self.opened, "%Y-%m-%d").ok()?;
        let days = (at.date_naive() - opened).num_days();
        (days >= 0).then_some(days)
    }

    pub(super) fn sim_change_minutes(&self, at: Time) -> Option<i64> {
        let changed = parse_time(self.sim_changed.as_deref()?).ok()?;
        (changed <= at).then(|| (at - changed).num_minutes())
    }

    pub(super) fn business(&self) -> bool {
        let kind = self.kind.to_ascii_uppercase();
        ["MERCHANT", "AGENT", "BUSINESS", "SHOP"]
            .iter()
            .any(|s| kind.contains(s))
    }
}

#[derive(Clone, Eq, PartialEq)]
pub(super) struct Side {
    pub(super) bank: String,
    pub(super) account: Option<String>,
}

impl Side {
    fn new(bank: String, account: Option<String>) -> Result<Self, TraceError> {
        if !valid_id(&bank) || account.as_ref().is_some_and(|a| !valid_id(a)) {
            return Err(TraceError::InvalidObservation);
        }
        if account.as_deref() == Some("CASH") || bank == "CASH" && account.is_none() {
            return Ok(Self {
                bank: "CASH".into(),
                account: Some("CASH".into()),
            });
        }
        if bank == "CASH" {
            return Err(TraceError::InvalidObservation);
        }
        Ok(Self { bank, account })
    }

    pub(super) fn key(&self) -> Option<AccountKey> {
        let account = self.account.as_ref()?;
        (!self.cash()).then(|| AccountKey {
            bank: self.bank.clone(),
            account: account.clone(),
        })
    }

    pub(super) fn cash(&self) -> bool {
        self.bank == "CASH"
    }

    fn combined(&self, other: &Self) -> Result<Self, TraceError> {
        if self.bank != other.bank
            || matches!((&self.account, &other.account), (Some(a), Some(b)) if a != b)
        {
            return Err(TraceError::ConflictingObservation);
        }
        Ok(Self {
            bank: self.bank.clone(),
            account: self.account.clone().or_else(|| other.account.clone()),
        })
    }
}

#[derive(Clone)]
pub(super) struct ObservedTransfer {
    pub(super) reference: String,
    pub(super) at: Time,
    pub(super) amount: u64,
    pub(super) from: Side,
    pub(super) to: Side,
}

impl ObservedTransfer {
    pub(super) fn full(value: Transfer) -> Result<Self, TraceError> {
        let from = Side::new(value.from_bank, Some(value.from_account))?;
        let to = Side::new(value.to_bank, Some(value.to_account))?;
        Self::new(value.reference, &value.at, value.amount, from, to)
    }

    pub(super) fn perspective(
        key: &AccountKey,
        value: AccountTransfer,
    ) -> Result<Self, TraceError> {
        if !key.valid() {
            return Err(TraceError::InvalidObservation);
        }
        let own = Side::new(key.bank.clone(), Some(key.account.clone()))?;
        let other = Side::new(value.other_bank, value.other)?;
        let (from, to) = match value.dir {
            Direction::In => (other, own),
            Direction::Out => (own, other),
        };
        Self::new(value.reference, &value.at, value.amount, from, to)
    }

    fn new(
        reference: String,
        at: &str,
        amount: u64,
        from: Side,
        to: Side,
    ) -> Result<Self, TraceError> {
        if !valid_id(&reference) || amount == 0 || from.cash() && to.cash() {
            return Err(TraceError::InvalidObservation);
        }
        Ok(Self {
            reference,
            at: parse_time(at)?,
            amount,
            from,
            to,
        })
    }

    pub(super) fn combined(&self, other: &Self) -> Result<Self, TraceError> {
        if self.at != other.at || self.amount != other.amount {
            return Err(TraceError::ConflictingObservation);
        }
        Ok(Self {
            from: self.from.combined(&other.from)?,
            to: self.to.combined(&other.to)?,
            ..self.clone()
        })
    }
}
