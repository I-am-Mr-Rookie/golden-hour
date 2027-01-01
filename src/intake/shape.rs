use chrono::{DateTime, FixedOffset, NaiveDate};
use serde_json::{Number, Value};

pub(super) fn header(event: &Value) -> Option<(&str, i64, &'static str)> {
    let id = event.get("run_id")?.as_str()?;
    let n = whole(event.get("n")?.as_number()?)?;
    let kind = event.get("kind")?.as_str()?;
    if id.trim().is_empty() || id.len() > 256 || id.contains('\0') {
        return None;
    }
    if kind == "CONNECTION_CHECK" && n == 0 && time(&event["at"]).is_some() {
        return Some((id, n, "CONNECTION_CHECK"));
    }
    const KINDS: [&str; 9] = [
        "BANK_JOINED",
        "RUN_STARTED",
        "MESSAGE",
        "ACTION_RESULT",
        "CALLER_UPDATE",
        "TRANSFER_SEEN",
        "FREEZE_LAPSED",
        "RULE_CHANGE",
        "RUN_ENDED",
    ];
    (n > 0).then_some(())?;
    Some((id, n, KINDS.into_iter().find(|&known| known == kind)?))
}

pub(super) fn readable(event: &Value, kind: &str) -> bool {
    let Some(at) = time(&event["at"]) else {
        return false;
    };
    let strings = |keys| fields(event, keys);
    match kind {
        "BANK_JOINED" => bank(&event["bank"]).is_some() && strings(&["name", "token"]),
        "RUN_STARTED" => {
            matches!((time(&event["starts_at"]), time(&event["ends_at"])), (Some(start), Some(end)) if start <= at && at < end)
                && event["seconds_per_minute"]
                    .as_f64()
                    .is_some_and(|n| n > 0.0 && n <= 600.0)
        }
        "MESSAGE" => {
            let customer = &event["customer"];
            strings(&["id"])
                && bank(&event["bank"]).is_some()
                && event["text"].is_string()
                && fields(customer, &["id", "name"])
                && array(&customer["accounts"], nonempty)
                && event
                    .get("transfer_ref")
                    .is_some_and(|v| v.is_null() || nonempty(v))
                && array(&event["attachments"], file)
        }
        "ACTION_RESULT" => strings(&["action_id"]) && result(&event["result"]),
        "CALLER_UPDATE" => {
            strings(&["message_id", "info", "evidence_id"])
                && event["text"].is_string()
                && array(&event["attachments"], file)
        }
        "TRANSFER_SEEN" => strings(&["action_id", "account_id"]) && transfer(&event["transfer"]),
        "FREEZE_LAPSED" => strings(&["freeze_id", "account_id"]) && integer(&event["amount"]),
        "RULE_CHANGE" => {
            bank(&event["bank"]).is_some()
                && strings(&["withdrawn"])
                && document(&event["document"], &event["bank"])
                && array(&event["freezes_under_review"], nonempty)
        }
        "RUN_ENDED" => true,
        _ => false,
    }
}

pub(super) fn rule_bank(event: &Value) -> Option<&str> {
    if event["kind"] != "RULE_CHANGE" {
        return None;
    }
    let issuer = bank(&event["bank"])?;
    bank(&event["document"]["issuer"])
        .is_none_or(|document| document == issuer)
        .then_some(issuer)
}

fn document(value: &Value, issuer: &Value) -> bool {
    let date = |v: &Value| NaiveDate::parse_from_str(v.as_str()?, "%Y-%m-%d").ok();
    fields(value, &["id", "title"])
        && value["issuer"] == *issuer
        && matches!((date(&value["issued"]), date(&value["effective"])), (Some(issued), Some(effective)) if issued <= effective)
        && value
            .get("replaces")
            .is_none_or(|v| v.is_null() || nonempty(v))
        && ((nonempty(&value["body"]) && value["attachment"].is_null())
            || (value["body"].is_null() && file(&value["attachment"])))
}

fn transfer(value: &Value) -> bool {
    fields(value, &["ref", "other_bank"])
        && time(&value["at"]).is_some()
        && matches!(value["dir"].as_str(), Some("IN" | "OUT"))
        && integer(&value["amount"])
}

fn result(value: &Value) -> bool {
    if !value.is_object() || value.get("amount").is_some_and(|v| !integer(v)) {
        return false;
    }
    match value["status"].as_str() {
        Some("ACCEPTED") => nonempty(&value["freeze_id"]) || value["freeze_id"].is_null(),
        Some("APPROVED") => nonempty(&value["evidence_id"]),
        Some("AVAILABLE") => {
            nonempty(&value["evidence_id"])
                && value.get("text").is_none_or(Value::is_string)
                && value.get("attachments").is_none_or(|v| array(v, file))
        }
        Some("LATER" | "NONE" | "REJECTED" | "REFUSED") => true,
        None if !value["status"].is_null() => false,
        None => {
            (nonempty(&value["account_id"]) && time(&value["ends_at"]).is_some())
                || fields(value, &["phone", "code"])
                || array(&value["requests"], |v| {
                    fields(v, &["account_id", "basis", "status"])
                        && time(&v["sent_at"]).is_some()
                        && integer(&v["amount"])
                })
        }
        _ => false,
    }
}

fn time(value: &Value) -> Option<DateTime<FixedOffset>> {
    DateTime::parse_from_rfc3339(value.as_str()?).ok()
}

fn file(value: &Value) -> bool {
    fields(value, &["id", "name", "content_type", "url"])
}

fn bank(value: &Value) -> Option<&str> {
    let bank = value.as_str()?;
    super::BANKS.contains(&bank).then_some(bank)
}

fn nonempty(value: &Value) -> bool {
    value.as_str().is_some_and(|s| !s.trim().is_empty())
}

fn fields(value: &Value, keys: &[&str]) -> bool {
    keys.iter().all(|key| nonempty(&value[*key]))
}

fn array(value: &Value, f: impl Fn(&Value) -> bool) -> bool {
    value.as_array().is_some_and(|items| items.iter().all(f))
}

fn integer(value: &Value) -> bool {
    value.as_number().and_then(whole).is_some()
}

fn is_clock_speed_field(clock_root: bool, key: &str) -> bool {
    clock_root && key == "seconds_per_minute"
}

// Validate before mutating so quarantine can retain the untouched value from replay.
pub(super) fn jsonb_safe(value: &Value, root: bool) -> bool {
    match value {
        Value::Object(fields) => {
            let clock_root = root && value["kind"] == "RUN_STARTED";
            fields.iter().all(|(key, field)| {
                !key.contains('\0')
                    && if is_clock_speed_field(clock_root, key) {
                        field.as_f64().is_some_and(|n| n > 0.0 && n <= 600.0)
                    } else {
                        jsonb_safe(field, false)
                    }
            })
        }
        Value::Array(items) => items.iter().all(|v| jsonb_safe(v, false)),
        Value::Number(n) => whole(n).is_some(),
        Value::String(s) => !s.contains('\0'),
        _ => true,
    }
}

pub(super) fn normalize(value: &mut Value, root: bool) {
    let clock = root && value["kind"] == "RUN_STARTED";
    match value {
        Value::Object(fields) => {
            for (key, field) in fields {
                if is_clock_speed_field(clock, key) {
                    *field = field.as_f64().expect("validated clock speed").into();
                } else {
                    normalize(field, false);
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(|v| normalize(v, false)),
        Value::Number(n) if !n.is_i64() => *n = whole(n).expect("validated integer").into(),
        _ => {}
    }
}

// JSON decimals must be tested from base-ten digits, not rounded through f64.
fn whole(n: &Number) -> Option<i64> {
    if let Some(n) = n.as_i64() {
        return Some(n);
    }
    let raw = n.to_string();
    let (mantissa, exponent) = raw.split_once(['e', 'E']).unwrap_or((&raw, "0"));
    let negative = mantissa.starts_with('-');
    let mantissa = mantissa.trim_start_matches('-');
    let (int, frac) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let digits = int.bytes().chain(frac.bytes());
    let Some(start) = digits.clone().position(|d| d != b'0') else {
        return Some(0);
    };
    let end = digits.clone().rev().position(|d| d != b'0')?;
    let significant = int.len() + frac.len() - start - end;
    let places = i64::try_from(int.len()).ok()? + i64::from(exponent.parse::<i32>().ok()?)
        - i64::try_from(start).ok()?;
    if !(1..=19).contains(&places) || (places as usize) < significant {
        return None;
    }
    digits
        .skip(start)
        .take(significant)
        .chain(std::iter::repeat_n(b'0', places as usize - significant))
        .try_fold(0i64, |acc, d| {
            let d = i64::from(d - b'0');
            acc.checked_mul(10)?
                .checked_add(if negative { -d } else { d })
        })
}
