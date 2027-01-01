use std::collections::HashSet;

use axum::{Json, extract::rejection::JsonRejection};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use sqlx::types::Json as PgJson;

use super::{Api, Error, RouteId, auth::Session, bank, input, numeric_id, ok, route_id, text};

#[derive(sqlx::FromRow)]
struct CaseRow {
    id: String,
    record: Value,
    corrections: Value,
}

pub(super) async fn cases(mut session: Session) -> Api<Value> {
    let scope = session.user.scope()?;
    let rows = sqlx::query_as::<_, CaseRow>(
        "SELECT c.id, c.record, COALESCE((SELECT jsonb_agg(
           jsonb_build_object('id', r.id, 'bank', r.bank, 'reason', r.reason) ORDER BY r.id)
           FROM corrections r WHERE r.case_id = c.id AND ($1::text IS NULL OR r.bank = $1)), '[]') AS corrections
         FROM case_records c WHERE $1::text IS NULL OR
           (jsonb_typeof(c.record->'banks') = 'array' AND c.record->'banks' ? $1)
         ORDER BY c.updated_at DESC, c.id",
    )
    .bind(scope)
    .fetch_all(&mut *session.tx)
    .await?;
    let ids: HashSet<_> = rows.iter().map(|row| row.id.as_str()).collect();
    let mut failures = Vec::new();
    let mut total_cost = 0.0;
    let cases: Vec<_> = rows
        .iter()
        .map(|row| {
            let view = project(row, scope, |id| ids.contains(id));
            total_cost += cost(&view, "llm_cost_usd");
            if scope.is_none() {
                failures.extend(items(&view, "steps").filter_map(|step| {
                    let result = step.get("result")?.as_str()?;
                    let kind = step.get("kind").and_then(Value::as_str);
                    if matches!(result, "FAILED" | "ERROR" | "REJECTED") && kind != Some("CLOSE") {
                        let mut failure = fields(step, &["bank", "at", "kind", "result"]);
                        failure.insert("case_id".into(), json!(row.id));
                        Some(failure)
                    } else {
                        None
                    }
                }));
            }
            view
        })
        .collect();
    if scope.is_none() {
        let extra_micros: f64 = sqlx::query_scalar(
            "SELECT (COALESCE((SELECT SUM(cost_microusd) FROM engine_replies
                               WHERE cost_microusd >= 0), 0)
                    + COALESCE((SELECT SUM(CASE
                          WHEN jsonb_typeof(a) = 'object'
                           AND a->'usage'->>'cost_microusd' ~ '^[0-9]{1,18}$'
                          THEN (a->'usage'->>'cost_microusd')::bigint END)
                       FROM engine_rule_reads
                       CROSS JOIN LATERAL jsonb_array_elements(CASE
                           WHEN jsonb_typeof(attempts) = 'array' THEN attempts
                           ELSE '[]'::jsonb END) a), 0))::double precision",
        )
        .fetch_one(&mut *session.tx)
        .await?;
        total_cost += extra_micros / 1_000_000.0;
    }
    Ok(Json(
        json!({"cases": cases, "total_cost_usd": total_cost, "failures": failures}),
    ))
}

pub(super) async fn case(mut session: Session, path: RouteId) -> Api<Value> {
    let scope = session.user.scope()?;
    let id = route_id(path)?;
    let row = sqlx::query_as::<_, CaseRow>(
        "SELECT c.id, c.record, COALESCE((SELECT jsonb_agg(
           jsonb_build_object('id', r.id, 'bank', r.bank, 'reason', r.reason) ORDER BY r.id)
           FROM corrections r WHERE r.case_id = c.id AND ($2::text IS NULL OR r.bank = $2)), '[]') AS corrections
         FROM case_records c WHERE c.id = $1 AND ($2::text IS NULL OR
           (jsonb_typeof(c.record->'banks') = 'array' AND c.record->'banks' ? $2))",
    )
    .bind(&id)
    .bind(scope)
    .fetch_optional(&mut *session.tx)
    .await?
    .ok_or(Error::MISSING)?;
    let linked: Vec<&str> = items(&row.record, "linked")
        .filter_map(Value::as_str)
        .collect();
    let authorized = if linked.is_empty() {
        HashSet::new()
    } else {
        sqlx::query_scalar::<_, String>(
            "SELECT id FROM case_records WHERE id = ANY($1) AND ($2::text IS NULL OR
               (jsonb_typeof(record->'banks') = 'array' AND record->'banks' ? $2))",
        )
        .bind(&linked)
        .bind(scope)
        .fetch_all(&mut *session.tx)
        .await?
        .into_iter()
        .collect()
    };
    Ok(Json(project(&row, scope, |id| authorized.contains(id))))
}

fn items<'a>(record: &'a Value, key: &str) -> impl Iterator<Item = &'a Value> {
    record
        .get(key)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
}

fn fields(row: &Value, keys: &[&str]) -> Map<String, Value> {
    keys.iter()
        .filter_map(|&key| {
            let value = row.get(key)?;
            (!value.is_array() && !value.is_object()).then(|| (key.to_owned(), value.clone()))
        })
        .collect()
}

fn strings(row: &Value, key: &str) -> Value {
    Value::Array(
        items(row, key)
            .filter(|value| value.is_string())
            .cloned()
            .collect(),
    )
}

fn code<'a>(row: &'a Value, key: &str) -> Option<&'a str> {
    row.get(key)
        .and_then(Value::as_str)
        .filter(|code| bank(code))
}

fn cost(row: &Value, key: &str) -> f64 {
    row.get(key)
        .and_then(Value::as_f64)
        .filter(|cost| cost.is_finite() && *cost >= 0.0)
        .unwrap_or(0.0)
}

fn project(row: &CaseRow, scope: Option<&str>, may_link: impl Fn(&str) -> bool) -> Value {
    let record = &row.record;
    let mut output = fields(
        record,
        &[
            "run", "status", "outcome", "urgent", "unsure", "stolen", "frozen", "cash_out",
        ],
    );
    output.insert("id".into(), json!(row.id));
    output.insert(
        "banks".into(),
        Value::Array(
            items(record, "banks")
                .filter(|value| value.as_str().is_some_and(bank))
                .cloned()
                .collect(),
        ),
    );
    let mine = |entry: &Value| scope.is_none() || scope == code(entry, "bank");
    output.insert(
        "callers".into(),
        Value::Array(
            items(record, "callers")
                .filter(|entry| mine(entry))
                .map(|entry| {
                    Value::Object(fields(
                        entry,
                        &["name", "bank", "message", "language", "at"],
                    ))
                })
                .collect(),
        ),
    );
    output.insert(
        "talk".into(),
        Value::Array(
            items(record, "talk")
                .filter(|entry| mine(entry))
                .map(|entry| {
                    let mut turn = fields(entry, &["at", "bank", "from", "text"]);
                    turn.insert("evidence".into(), strings(entry, "evidence"));
                    Value::Object(turn)
                })
                .collect(),
        ),
    );
    output.insert(
        "accounts".into(),
        Value::Array(
            items(record, "accounts")
                .filter_map(|entry| {
                    if mine(entry) {
                        let mut account = fields(entry, &["bank", "account", "role", "frozen"]);
                        account.insert("why".into(), strings(entry, "why"));
                        account.insert("evidence".into(), strings(entry, "evidence"));
                        return Some(Value::Object(account));
                    }
                    let bank = code(entry, "bank")?;
                    let role = entry.get("role")?.as_str()?;
                    if !matches!(role, "CALLER" | "SUSPECTED" | "PASSED" | "ORDINARY" | "UNSURE") {
                        return None;
                    }
                    Some(json!({"bank":bank,"role":role,"frozen":entry["frozen"].as_u64().unwrap_or_default()}))
                })
                .collect(),
        ),
    );
    let steps: Vec<_> = items(record, "steps")
        .filter(|entry| mine(entry))
        .map(|entry| {
            let mut step = fields(
                entry,
                &[
                    "n",
                    "at",
                    "bank",
                    "kind",
                    "title",
                    "result",
                    "reason",
                    "unsure",
                    "model",
                    "input_tokens",
                    "output_tokens",
                    "cached_tokens",
                    "estimated",
                    "cost_usd",
                ],
            );
            if let Some(count) = entry.get("repeat_count").filter(|value| value.is_u64()) {
                step.insert("repeat_count".into(), count.clone());
            }
            for key in ["documents", "evidence"] {
                step.insert(key.into(), strings(entry, key));
            }
            if scope.is_none()
                && entry["action_evidence"]
                    .as_array()
                    .is_some_and(|items| !items.is_empty())
            {
                step.insert("evidence".into(), strings(entry, "action_evidence"));
            }
            Value::Object(step)
        })
        .collect();
    let estimate = if scope.is_some() {
        steps.iter().map(|step| cost(step, "cost_usd")).sum()
    } else {
        cost(record, "llm_cost_usd")
    };
    output.insert("llm_cost_usd".into(), json!(estimate));
    output.insert("steps".into(), Value::Array(steps));
    output.insert(
        "freezes".into(),
        Value::Array(
            items(record, "freezes")
                .filter(|entry| scope.is_none() || code(entry, "bank").is_some())
                .map(|entry| {
                    Value::Object(if mine(entry) {
                        fields(
                            entry,
                            &[
                                "id", "bank", "account", "at", "amount", "status", "basis", "kind",
                            ],
                        )
                    } else {
                        fields(entry, &["bank", "at", "amount", "status"])
                    })
                })
                .collect(),
        ),
    );
    output.insert(
        "money".into(),
        Value::Array(
            items(record, "money")
                .filter_map(|entry| {
                    if scope.is_none() {
                        return Some(Value::Object(fields(
                            entry,
                            &["from", "to", "from_bank", "to_bank", "amount", "at", "ref"],
                        )));
                    }
                    let from = code(entry, "from_bank");
                    let to = code(entry, "to_bank");
                    if from.is_none() && to.is_none() {
                        return None;
                    }
                    let mut leg = fields(entry, &["amount", "at"]);
                    if let Some(from) = from {
                        leg.insert("from_bank".into(), json!(from));
                    }
                    if let Some(to) = to {
                        leg.insert("to_bank".into(), json!(to));
                    }
                    for (key, bank) in [("from", from), ("to", to)] {
                        if let Some(value) = entry.get(key).and_then(Value::as_str) {
                            if scope == bank || (bank.is_none() && value == "CASH") {
                                leg.insert(key.into(), json!(value));
                            }
                        }
                    }
                    if from == scope && to == scope {
                        leg.extend(fields(entry, &["ref"]));
                    }
                    Some(Value::Object(leg))
                })
                .collect(),
        ),
    );
    output.insert(
        "linked".into(),
        Value::Array(
            items(record, "linked")
                .filter(|id| id.as_str().is_some_and(&may_link))
                .cloned()
                .collect(),
        ),
    );
    output.insert("corrections".into(), row.corrections.clone());
    Value::Object(output)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Correction {
    reason: String,
}

pub(super) async fn correct(
    mut session: Session,
    path: RouteId,
    payload: Result<Json<Correction>, JsonRejection>,
) -> Api<Value> {
    let bank = session.user.officer()?;
    let id = route_id(path)?;
    let Correction { reason } = input(payload)?;
    let reason = text(&reason, 2000)?;
    let correction = sqlx::query_scalar::<_, Value>(
        "INSERT INTO corrections (case_id, bank, reason)
         SELECT id, $2, $3 FROM case_records WHERE id = $1
            AND jsonb_typeof(record->'banks') = 'array' AND record->'banks' ? $2
         RETURNING jsonb_build_object('id', id, 'bank', bank, 'reason', reason)",
    )
    .bind(id)
    .bind(bank)
    .bind(reason)
    .fetch_optional(&mut *session.tx)
    .await?
    .ok_or(Error::MISSING)?;
    session.tx.commit().await?;
    Ok(Json(correction))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Notice {
    title: String,
    body: String,
}

pub(super) async fn notices(mut session: Session) -> Api<Value> {
    let bank = session.user.officer()?;
    let rows = sqlx::query_scalar::<_, Value>(
        "SELECT jsonb_build_object('id', id, 'title', title, 'body', body) FROM notices WHERE bank = $1 ORDER BY id DESC",
    )
    .bind(bank)
    .fetch_all(&mut *session.tx)
    .await?;
    Ok(Json(json!({"notices": rows})))
}

pub(super) async fn add_notice(
    mut session: Session,
    payload: Result<Json<Notice>, JsonRejection>,
) -> Api<Value> {
    let bank = session.user.officer()?;
    let Notice { title, body } = input(payload)?;
    let notice = sqlx::query_scalar::<_, Value>(
        "INSERT INTO notices (bank, title, body) VALUES ($1, $2, $3)
         RETURNING jsonb_build_object('id', id, 'title', title, 'body', body)",
    )
    .bind(bank)
    .bind(text(&title, 160)?)
    .bind(text(&body, 4000)?)
    .fetch_one(&mut *session.tx)
    .await?;
    session.tx.commit().await?;
    Ok(Json(notice))
}

pub(super) async fn replace_notice(
    mut session: Session,
    path: RouteId,
    payload: Result<Json<Notice>, JsonRejection>,
) -> Api<Value> {
    let bank = session.user.officer()?;
    let id = numeric_id(path)?;
    let Notice { title, body } = input(payload)?;
    let notice = sqlx::query_scalar::<_, Value>(
        "UPDATE notices SET title = $3, body = $4 WHERE id = $1 AND bank = $2
         RETURNING jsonb_build_object('id', id, 'title', title, 'body', body)",
    )
    .bind(id)
    .bind(bank)
    .bind(text(&title, 160)?)
    .bind(text(&body, 4000)?)
    .fetch_optional(&mut *session.tx)
    .await?
    .ok_or(Error::MISSING)?;
    session.tx.commit().await?;
    Ok(Json(notice))
}

pub(super) async fn delete_notice(mut session: Session, path: RouteId) -> Api<Value> {
    let bank = session.user.officer()?;
    let id = numeric_id(path)?;
    let result = sqlx::query("DELETE FROM notices WHERE id = $1 AND bank = $2")
        .bind(id)
        .bind(bank)
        .execute(&mut *session.tx)
        .await?;
    if result.rows_affected() == 0 {
        return Err(Error::MISSING);
    }
    session.tx.commit().await?;
    Ok(ok())
}

pub async fn store_documents<'a>(
    db: impl sqlx::PgExecutor<'a>,
    documents: &[Value],
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO portal_documents (id, issuer, title, body)
         SELECT DISTINCT ON (id) id, issuer, title, body
         FROM jsonb_to_recordset($1) AS doc(id text, issuer text, title text, body text)
         WHERE issuer IN ('CITY','BCB','DOEL','NEON','OHB','SKY') AND id <> '' AND title <> ''
         ORDER BY id
         ON CONFLICT (id) DO UPDATE SET issuer = EXCLUDED.issuer, title = EXCLUDED.title, body = EXCLUDED.body",
    )
    .bind(PgJson(documents))
    .execute(db)
    .await?;
    Ok(())
}

pub(super) async fn documents(mut session: Session) -> Api<Value> {
    let scope = session.user.scope()?;
    let docs = sqlx::query_scalar::<_, Value>(
        "SELECT jsonb_build_object('id', id, 'issuer', issuer, 'title', title, 'body', body)
         FROM portal_documents WHERE $1::text IS NULL OR issuer IN ('CITY', $1) ORDER BY issuer, title, id",
    )
    .bind(scope)
    .fetch_all(&mut *session.tx)
    .await?;
    Ok(Json(json!({"documents": docs})))
}
