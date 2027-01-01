use std::{sync::Arc, time::Duration};

use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Request, State as AxumState, rejection::JsonRejection},
    http::{StatusCode, header},
    middleware::{self, Next},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
};
use chrono::DateTime;
use serde_json::Value;
use sqlx::{PgPool, types::Json as PgJson};
use subtle::ConstantTimeEq;

#[derive(Clone)]
pub(crate) struct Source {
    pub city_url: String,
    pub city_instance: String,
}

#[derive(Clone)]
pub(crate) struct State {
    pub pool: PgPool,
    pub source: Source,
    pub key: Arc<[u8]>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Ingested {
    ConnectionCheck,
    Event { run_id: i64, inserted: bool },
}

#[derive(Debug)]
pub(crate) enum IngestError {
    InvalidEvent,
    Conflict,
    Storage,
}

impl From<sqlx::Error> for IngestError {
    fn from(_: sqlx::Error) -> Self {
        Self::Storage
    }
}

pub(crate) fn router(state: State) -> Router {
    let events = post(receive).layer(DefaultBodyLimit::max(1_048_576)).layer(
        middleware::from_fn_with_state(state.key.clone(), authenticate),
    );
    Router::new()
        .route(
            "/",
            get(|| async { Html(include_str!("../web/index.html")) }),
        )
        .route("/healthz", get(|| async { StatusCode::OK }))
        .route("/events", events)
        .with_state(state)
}

async fn authenticate(AxumState(key): AxumState<Arc<[u8]>>, req: Request, next: Next) -> Response {
    let mut headers = req.headers().get_all(header::AUTHORIZATION).iter();
    let valid = headers
        .next()
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split_once(' '))
        .is_some_and(|(scheme, token)| {
            scheme.eq_ignore_ascii_case("Bearer")
                && bool::from(token.trim_start_matches(' ').as_bytes().ct_eq(key.as_ref()))
        });
    if !valid || headers.next().is_some() {
        return (
            StatusCode::UNAUTHORIZED,
            [(header::WWW_AUTHENTICATE, "Bearer")],
        )
            .into_response();
    }
    match tokio::time::timeout(Duration::from_secs(3), next.run(req)).await {
        Ok(response) => response,
        Err(_) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
}

async fn receive(
    AxumState(state): AxumState<State>,
    json: Result<Json<Value>, JsonRejection>,
) -> StatusCode {
    let Json(payload) = match json {
        Ok(payload) => payload,
        Err(rejection) => return rejection.status(),
    };
    match ingest(&state.pool, &state.source, payload).await {
        Ok(_) => StatusCode::OK,
        Err(IngestError::InvalidEvent) => StatusCode::BAD_REQUEST,
        Err(IngestError::Conflict) => StatusCode::CONFLICT,
        Err(IngestError::Storage) => StatusCode::SERVICE_UNAVAILABLE,
    }
}

pub(crate) async fn ingest(
    pool: &PgPool,
    source: &Source,
    mut payload: Value,
) -> Result<Ingested, IngestError> {
    normalize_numbers(&mut payload, true)?;
    let (external_id, n, kind) = event_header(&payload).ok_or(IngestError::InvalidEvent)?;
    if kind == "CONNECTION_CHECK" {
        return Ok(Ingested::ConnectionCheck);
    }

    let mut tx = pool.begin().await?;
    // The upsert locks this run until receipt and cursor commit together.
    let (run_id, cursor): (i64, i64) = sqlx::query_as(
        "INSERT INTO city_runs (city_url, city_instance, external_run_id) VALUES ($1, $2, $3)
         ON CONFLICT (city_url, city_instance, external_run_id)
         DO UPDATE SET external_run_id = EXCLUDED.external_run_id
         RETURNING id, replay_cursor",
    )
    .bind(&source.city_url)
    .bind(&source.city_instance)
    .bind(external_id)
    .fetch_one(&mut *tx)
    .await?;
    let inserted = sqlx::query(
        "INSERT INTO city_events (run_id, n, kind, payload) VALUES ($1, $2, $3, $4)
         ON CONFLICT (run_id, n) DO NOTHING",
    )
    .bind(run_id)
    .bind(n)
    .bind(kind)
    .bind(PgJson(&payload))
    .execute(&mut *tx)
    .await?
    .rows_affected()
        == 1;

    if !inserted {
        let same: bool =
            sqlx::query_scalar("SELECT payload = $3 FROM city_events WHERE run_id = $1 AND n = $2")
                .bind(run_id)
                .bind(n)
                .bind(PgJson(&payload))
                .fetch_one(&mut *tx)
                .await?;
        if !same {
            return Err(IngestError::Conflict);
        }
    } else if cursor.checked_add(1) == Some(n) {
        sqlx::query(
            "WITH RECURSIVE contiguous(n) AS (
                 SELECT $2::bigint
                 UNION ALL
                 SELECT event.n FROM contiguous
                 JOIN city_events event ON event.run_id = $1 AND event.n = contiguous.n + 1
             ), tip AS (SELECT max(n) AS n FROM contiguous)
             UPDATE city_runs SET replay_cursor = tip.n, ended_at = COALESCE(ended_at, (
                 SELECT (payload->>'at')::timestamptz FROM city_events
                 WHERE run_id = $1 AND n > $2 AND n <= tip.n AND kind = 'RUN_ENDED'
                 ORDER BY n LIMIT 1
             )) FROM tip WHERE id = $1",
        )
        .bind(run_id)
        .bind(cursor)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(Ingested::Event { run_id, inserted })
}

// The wire format may encode an integer as a decimal, including in nested transfers.
fn normalize_numbers(value: &mut Value, root: bool) -> Result<(), IngestError> {
    match value {
        Value::Object(fields) => {
            for (key, field) in fields {
                if !(root && key == "seconds_per_minute") {
                    normalize_numbers(field, false)?;
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                normalize_numbers(item, false)?;
            }
        }
        Value::Number(n) if !n.is_i64() => {
            let f = n.as_f64().ok_or(IngestError::InvalidEvent)?;
            if f.fract() != 0.0 || f.abs() >= 9_007_199_254_740_992.0 {
                return Err(IngestError::InvalidEvent);
            }
            *n = (f as i64).into();
        }
        _ => {}
    }
    Ok(())
}

fn event_header(payload: &Value) -> Option<(&str, i64, &str)> {
    let run_id = payload.get("run_id")?.as_str()?;
    let n = payload.get("n")?.as_i64()?;
    let kind = payload.get("kind")?.as_str()?;
    if run_id.trim().is_empty() || run_id.len() > 256 || !timestamp(&payload["at"]) {
        return None;
    }
    if kind == "CONNECTION_CHECK" {
        return (n == 0).then_some((run_id, n, kind));
    }
    let strings = |keys: &[&str]| keys.iter().all(|key| payload[*key].is_string());
    let valid = match kind {
        "BANK_JOINED" => {
            strings(&["bank", "name"]) && payload["token"].as_str().is_some_and(|s| !s.is_empty())
        }
        "RUN_STARTED" => {
            timestamp(&payload["starts_at"])
                && timestamp(&payload["ends_at"])
                && payload["seconds_per_minute"]
                    .as_f64()
                    .is_some_and(|n| n > 0.0 && n <= 600.0)
        }
        "MESSAGE" => {
            strings(&["id", "bank", "text"])
                && payload["customer"].is_object()
                && payload
                    .get("transfer_ref")
                    .is_some_and(|value| value.is_null() || value.is_string())
                && payload["attachments"].is_array()
        }
        "ACTION_RESULT" => strings(&["action_id"]) && payload["result"].is_object(),
        "CALLER_UPDATE" => {
            strings(&["message_id", "info", "evidence_id", "text"])
                && payload["attachments"].is_array()
        }
        "TRANSFER_SEEN" => strings(&["action_id", "account_id"]) && payload["transfer"].is_object(),
        "FREEZE_LAPSED" => strings(&["freeze_id", "account_id"]) && payload["amount"].is_i64(),
        "RULE_CHANGE" => {
            strings(&["bank", "withdrawn"])
                && payload["document"].is_object()
                && payload["freezes_under_review"].is_array()
        }
        "RUN_ENDED" => true,
        _ => false,
    };
    (n > 0 && valid).then_some((run_id, n, kind))
}

fn timestamp(value: &Value) -> bool {
    value
        .as_str()
        .is_some_and(|text| DateTime::parse_from_rfc3339(text).is_ok())
}

#[cfg(test)]
#[test]
fn decimal_event_numbers_are_lossless() {
    use serde_json::json;
    for kind in [
        "BANK_JOINED", "RUN_STARTED", "MESSAGE", "ACTION_RESULT", "CALLER_UPDATE",
        "TRANSFER_SEEN", "FREEZE_LAPSED", "RULE_CHANGE", "RUN_ENDED", "CONNECTION_CHECK",
    ] {
        let mut event = json!({"kind":kind,"n":3.0,"transfer":[{"amount":12.0}]});
        normalize_numbers(&mut event, true).unwrap();
        assert_eq!(event["n"].as_i64(), Some(3));
        assert_eq!(event["transfer"][0]["amount"].as_i64(), Some(12));
    }
    for bad in [json!({"n":1.5}), json!({"transfer":{"amount":12.5}})] {
        assert!(normalize_numbers(&mut bad.clone(), true).is_err());
    }
    let at = "2031-02-01T10:00:00Z";
    for speed in [9.0, 1.5, 0.0, -1.0] {
        let mut event = json!({"kind":"RUN_STARTED","n":5.0,"run_id":"fixture",
            "at":at,"starts_at":at,"ends_at":at,"seconds_per_minute":speed});
        normalize_numbers(&mut event, true).unwrap();
        assert_eq!(event_header(&event).is_some(), speed > 0.0);
    }
}
