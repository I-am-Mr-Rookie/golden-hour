#[path = "intake/shape.rs"]
mod shape;

use std::{borrow::Cow, sync::Arc, time::Duration};

use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, Request, State as AxumState, rejection::JsonRejection},
    http::{StatusCode, header},
    middleware::{self, Next},
    response::{Html, IntoResponse, Response},
    routing::{MethodRouter, get, post},
};
use serde_json::{Value, json, value::RawValue};
use sqlx::{PgConnection, PgPool, types::Json as PgJson};
use subtle::ConstantTimeEq;

pub(crate) const BANKS: [&str; 5] = ["BCB", "DOEL", "NEON", "OHB", "SKY"];
const CONSOLE_AT_ROOT: bool = false;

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
    let console = static_asset("console/dist/index.html", "text/html; charset=utf-8");
    let desk = get(|| async { Html(include_str!("../web/index.html")) });
    let home = if CONSOLE_AT_ROOT {
        console.clone().unwrap_or(desk)
    } else {
        desk
    };
    let mut app = Router::new()
        .route("/healthz", get(|| async { StatusCode::OK }))
        .route("/events", events)
        .with_state(state)
        .route("/", home);
    if let Some(console) = console {
        app = app
            .route("/console", console.clone())
            .route("/console/", console);
    }
    // Only fixed paths are public. A Cargo-only checkout has no bundles.
    for (route, path, mime) in [
        (
            "/desk.js",
            "web/dist/desk.js",
            "text/javascript; charset=utf-8",
        ),
        ("/desk.css", "web/dist/desk.css", "text/css; charset=utf-8"),
        (
            "/console/app.js",
            "console/dist/app.js",
            "text/javascript; charset=utf-8",
        ),
        (
            "/console/app.css",
            "console/dist/app.css",
            "text/css; charset=utf-8",
        ),
    ] {
        if let Some(asset) = static_asset(path, mime) {
            app = app.route(route, asset);
        }
    }
    app
}

fn static_asset(path: &str, mime: &'static str) -> Option<MethodRouter> {
    let bytes = Bytes::from(std::fs::read(path).ok()?);
    Some(get(move || async move {
        (
            [
                (header::CONTENT_TYPE, mime),
                (header::CACHE_CONTROL, "no-cache"),
                (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            ],
            bytes,
        )
    }))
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
    json: Result<Json<Box<RawValue>>, JsonRejection>,
) -> StatusCode {
    let Json(raw) = match json {
        Ok(payload) => payload,
        Err(rejection) => return rejection.status(),
    };
    let Ok(payload) = serde_json::from_str(raw.get()) else {
        return StatusCode::BAD_REQUEST;
    };
    match persist(&state.pool, &state.source, payload, Some(raw.get())).await {
        Ok(_) => StatusCode::OK,
        Err(IngestError::InvalidEvent) => StatusCode::BAD_REQUEST,
        Err(IngestError::Conflict) => StatusCode::CONFLICT,
        Err(IngestError::Storage) => StatusCode::SERVICE_UNAVAILABLE,
    }
}

pub(crate) async fn ingest(
    pool: &PgPool,
    source: &Source,
    payload: Value,
) -> Result<Ingested, IngestError> {
    persist(pool, source, payload, None).await
}

async fn persist(
    pool: &PgPool,
    source: &Source,
    mut payload: Value,
    raw: Option<&str>,
) -> Result<Ingested, IngestError> {
    let (external_id, n, kind) = shape::header(&payload).ok_or(IngestError::InvalidEvent)?;
    if kind == "CONNECTION_CHECK" {
        return Ok(Ingested::ConnectionCheck);
    }
    let readable = shape::readable(&payload, kind) && shape::jsonb_safe(&payload, true);
    let quarantine_raw = (!readable).then(|| match raw {
        Some(bytes) => Cow::Borrowed(bytes),
        None => Cow::Owned(payload.to_string()),
    });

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
    let stub = if readable {
        shape::normalize(&mut payload, true);
        None
    } else {
        Some(json!({"n": n, "kind": kind}))
    };
    let stored = stub.as_ref().unwrap_or(&payload);
    let inserted = sqlx::query(
        "INSERT INTO city_events (run_id,n,kind,payload,processed_at)
         VALUES ($1,$2,$3,$4,CASE WHEN $5 THEN NULL ELSE clock_timestamp() END)
         ON CONFLICT (run_id,n) DO NOTHING",
    )
    .bind(run_id)
    .bind(n)
    .bind(kind)
    .bind(PgJson(stored))
    .bind(readable)
    .execute(&mut *tx)
    .await?
    .rows_affected()
        == 1;

    if !inserted {
        verify_duplicate(
            &mut tx,
            run_id,
            n,
            stub.as_ref(),
            &mut payload,
            quarantine_raw.as_deref(),
        )
        .await?;
    } else if let Some(raw) = quarantine_raw {
        sqlx::query(
            "INSERT INTO city_event_quarantine (run_id,n,bank,raw_payload) VALUES ($1,$2,$3,$4)",
        )
        .bind(run_id)
        .bind(n)
        .bind(shape::rule_bank(&payload))
        .bind(raw.as_bytes())
        .execute(&mut *tx)
        .await?;
    }

    if inserted && cursor.checked_add(1) == Some(n) {
        sqlx::query(
            "WITH RECURSIVE contiguous(n) AS (
                 SELECT $2::bigint
                 UNION ALL
                 SELECT event.n FROM contiguous
                 JOIN city_events event ON event.run_id = $1 AND event.n =
                   CASE WHEN contiguous.n < 9223372036854775807 THEN contiguous.n + 1 END
             ), tip AS (SELECT max(n) AS n FROM contiguous)
             UPDATE city_runs SET replay_cursor = tip.n, ended_at = COALESCE(ended_at, (
                 SELECT (payload->>'at')::timestamptz FROM city_events
                 WHERE run_id = $1 AND n > $2 AND n <= tip.n AND kind = 'RUN_ENDED' AND payload ? 'at'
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

async fn verify_duplicate(
    conn: &mut PgConnection,
    run_id: i64,
    n: i64,
    stub: Option<&Value>,
    payload: &mut Value,
    quarantine_raw: Option<&str>,
) -> Result<(), IngestError> {
    let (same, previous): (bool, Option<Vec<u8>>) = sqlx::query_as(
        "SELECT e.payload=$3, q.raw_payload FROM city_events e
         LEFT JOIN city_event_quarantine q USING (run_id,n) WHERE e.run_id=$1 AND e.n=$2",
    )
    .bind(run_id)
    .bind(n)
    .bind(PgJson(stub.unwrap_or(&*payload)))
    .fetch_one(conn)
    .await?;
    let unchanged = match (quarantine_raw, previous) {
        (None, None) => same,
        (Some(raw), Some(previous)) if same => {
            raw.as_bytes() == previous || {
                let mut original: Value =
                    serde_json::from_slice(&previous).map_err(|_| IngestError::Storage)?;
                // Replay may reserialize the same envelope rather than send the original bytes.
                original["n"] = n.into();
                payload["n"] = n.into();
                original == *payload
            }
        }
        _ => false,
    };
    if unchanged {
        Ok(())
    } else {
        Err(IngestError::Conflict)
    }
}
