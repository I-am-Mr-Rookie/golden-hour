#[path = "../src/intake.rs"]
mod intake;

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode, header},
};
use intake::{Ingested, Source, State, ingest, router};
use serde_json::{Value, json};
use sqlx::{PgPool, postgres::PgPoolOptions};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use tower::ServiceExt;

const FIXTURE_AUTH: &str = "Bearer synthetic-intake-fixture";

fn source(instance: &str) -> Source {
    Source {
        city_url: "http://city-fixture.invalid".into(),
        city_instance: instance.to_owned(),
    }
}

fn app(pool: PgPool, source: Source) -> Router {
    router(State {
        pool,
        source,
        key: Arc::from(FIXTURE_AUTH.split_once(' ').unwrap().1.as_bytes()),
    })
}

fn offline() -> Router {
    app(
        PgPoolOptions::new()
            .acquire_timeout(Duration::from_millis(100))
            .connect_lazy("postgres://fixture@127.0.0.1:1/fixture")
            .unwrap(),
        source("fixture-offline"),
    )
}

fn event(run: &str, n: i64, kind: &str) -> Value {
    let mut payload = json!({"run_id": run, "n": n, "kind": kind, "at": "2031-03-13T07:00:00Z"});
    if kind == "RUN_STARTED" {
        payload["starts_at"] = json!("2031-03-13T07:00:00Z");
        payload["ends_at"] = json!("2031-03-13T08:00:00Z");
        payload["seconds_per_minute"] = json!(9);
    }
    payload
}

async fn post(app: &Router, auth: &[&str], body: impl Into<Body>) -> axum::response::Response {
    let mut req = Request::post("/events").header(header::CONTENT_TYPE, "application/json");
    for value in auth {
        req = req.header(header::AUTHORIZATION, *value);
    }
    let response = app
        .clone()
        .oneshot(req.body(body.into()).unwrap())
        .await
        .unwrap();
    assert!(!response.headers().contains_key(header::LOCATION));
    response
}

#[tokio::test]
async fn health_and_status_work_without_database_or_redirect() {
    let app = offline();
    for path in ["/", "/healthz"] {
        let response = app
            .clone()
            .oneshot(Request::get(path).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert!(!response.headers().contains_key(header::LOCATION));
        if path == "/" {
            assert_eq!(
                response.headers()[header::CONTENT_TYPE],
                "text/html; charset=utf-8"
            );
            assert!(
                to_bytes(response.into_body(), 4096)
                    .await
                    .unwrap()
                    .windows(11)
                    .any(|part| part == b"Golden Hour")
            );
        }
    }
}

#[tokio::test]
async fn authentication_happens_before_body_parsing() {
    let app = offline();
    for values in [
        &[][..],
        &["Bearer synthetic-intake-fixturE"],
        &["Basic synthetic-intake-fixture"],
        &[FIXTURE_AUTH, FIXTURE_AUTH],
    ] {
        assert_eq!(
            post(&app, values, "not JSON").await.status(),
            StatusCode::UNAUTHORIZED
        );
    }
}

#[tokio::test]
async fn connection_check_is_acknowledged_without_storage() {
    let app = offline();
    let payload = event("fixture-connection", 0, "CONNECTION_CHECK");
    assert_eq!(
        post(&app, &[FIXTURE_AUTH], payload.to_string())
            .await
            .status(),
        StatusCode::OK
    );
}

#[tokio::test]
async fn rejects_malformed_events_and_oversize_bodies() {
    let app = offline();
    let invalid = [
        "{".to_owned(),
        "[]".to_owned(),
        event("fixture-shift", 0, "RUN_ENDED").to_string(),
        event("fixture-shift", 1, "CONNECTION_CHECK").to_string(),
        event("fixture-shift", 1, "NOT_AN_EVENT").to_string(),
        event("fixture-shift", 1, "BANK_JOINED").to_string(),
        json!({"run_id":"fixture-shift", "n":1, "kind":"RUN_ENDED", "at":"not a time"}).to_string(),
    ];
    for body in invalid {
        assert_eq!(
            post(&app, &[FIXTURE_AUTH], body).await.status(),
            StatusCode::BAD_REQUEST
        );
    }
    let mut body = event("fixture-connection", 0, "CONNECTION_CHECK").to_string();
    body.extend(std::iter::repeat_n(' ', 1_048_576 - body.len()));
    assert_eq!(
        post(&app, &[FIXTURE_AUTH], body.clone()).await.status(),
        StatusCode::OK
    );
    body.push(' ');
    assert_eq!(
        post(&app, &[FIXTURE_AUTH], body).await.status(),
        StatusCode::PAYLOAD_TOO_LARGE
    );
}

#[tokio::test]
async fn storage_failure_is_not_acknowledged() {
    let app = offline();
    let started = Instant::now();
    assert_eq!(
        post(
            &app,
            &[FIXTURE_AUTH],
            event("fixture-shift", 1, "RUN_STARTED").to_string()
        )
        .await
        .status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[tokio::test]
#[ignore = "requires TEST_DATABASE_URL pointing to a disposable PostgreSQL database"]
async fn committed_events_survive_restart_and_replay_fills_only_contiguous_gaps() {
    let db = std::env::var("TEST_DATABASE_URL").expect("set TEST_DATABASE_URL");
    let pool = PgPool::connect(&db)
        .await
        .expect("connect to test database");
    sqlx::migrate!()
        .run(&pool)
        .await
        .expect("apply intake migration");
    let session = format!(
        "intake-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    let first = source(&session);
    let app_first = app(pool.clone(), first.clone());
    let ended = event("fixture-shift", 3, "RUN_ENDED");
    let started = Instant::now();
    let (a, b) = tokio::join!(
        post(&app_first, &[FIXTURE_AUTH], ended.to_string()),
        post(&app_first, &[FIXTURE_AUTH], ended.to_string())
    );
    assert_eq!((a.status(), b.status()), (StatusCode::OK, StatusCode::OK));
    assert!(started.elapsed() < Duration::from_secs(5));
    let (id, cursor, is_ended): (i64, i64, bool) = sqlx::query_as(
        "SELECT id, replay_cursor, ended_at IS NOT NULL FROM city_runs WHERE city_instance = $1",
    )
    .bind(&session)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((cursor, is_ended), (0, false));
    assert_ne!(id.to_string(), ended["run_id"].as_str().unwrap());

    drop(app_first);
    pool.close().await;
    let pool = PgPool::connect(&db).await.expect("reconnect after restart");
    let app_restart = app(pool.clone(), first.clone());
    let started = event("fixture-shift", 1, "RUN_STARTED");
    assert_eq!(
        post(&app_restart, &[FIXTURE_AUTH], started.to_string())
            .await
            .status(),
        StatusCode::OK
    );
    let cursor: i64 = sqlx::query_scalar("SELECT replay_cursor FROM city_runs WHERE id = $1")
        .bind(id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(cursor, 1);
    let mut bank = event("fixture-shift", 2, "BANK_JOINED");
    bank["bank"] = json!("DOEL");
    bank["name"] = json!("Synthetic bank");
    bank["token"] = json!("synthetic-join-fixture");
    assert_eq!(
        ingest(&pool, &first, bank).await.unwrap(),
        Ingested::Event {
            run_id: id,
            inserted: true
        }
    );
    assert_eq!(
        ingest(&pool, &first, ended.clone()).await.unwrap(),
        Ingested::Event {
            run_id: id,
            inserted: false
        }
    );
    let mut changed = ended.clone();
    changed["at"] = json!("2031-03-13T07:00:01Z");
    assert_eq!(
        post(&app_restart, &[FIXTURE_AUTH], changed.to_string())
            .await
            .status(),
        StatusCode::CONFLICT
    );
    let snapshot: (i64, bool) =
        sqlx::query_as("SELECT replay_cursor, ended_at IS NOT NULL FROM city_runs WHERE id = $1")
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(snapshot, (3, true));
    let rows: Vec<(i64, Option<bool>)> = sqlx::query_as(
        "SELECT n, processed_at IS NULL FROM city_events WHERE run_id = $1 ORDER BY n",
    )
    .bind(id)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(rows, [(1, Some(true)), (2, Some(true)), (3, Some(true))]);

    let mut other_url = first.clone();
    other_url.city_url = "http://another-city-fixture.invalid".into();
    for (scope, run) in [
        (&source(&format!("{session}-fresh")), "fixture-shift"),
        (&other_url, "fixture-shift"),
        (&first, "fixture-parallel"),
    ] {
        let Ingested::Event {
            run_id,
            inserted: true,
        } = ingest(&pool, scope, event(run, 1, "RUN_STARTED"))
            .await
            .unwrap()
        else {
            panic!("expected a separate run");
        };
        assert_ne!(run_id, id);
        let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM city_events WHERE run_id = $1")
            .bind(run_id)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(rows, 1);
    }
}
