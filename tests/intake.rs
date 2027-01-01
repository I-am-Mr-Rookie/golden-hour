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
const RAW_BAD_RULE: &str = r#"{ "run_id":"fixture-quarantine", "n":2.0, "kind":"RULE_CHANGE", "at":"2031-03-13T07:00:00Z", "bank":"BCB", "document":"fixture-private-content" }"#;

#[ignore = "requires DATABASE_URL pointing to a disposable PostgreSQL server"]
#[sqlx::test(migrations = "./migrations")]
async fn unreadable_rule_does_not_stall_cursor_or_release_money_guard(pool: PgPool) {
    let scope = source("fixture-quarantine");
    let first = app(pool.clone(), scope.clone());
    assert_eq!(
        post(&first, &[FIXTURE_AUTH], RAW_BAD_RULE).await.status(),
        StatusCode::OK
    );
    let id: i64 = sqlx::query_scalar("SELECT id FROM city_runs WHERE city_instance=$1")
        .bind(&scope.city_instance)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(money_blocked(&pool, id, Some("DOEL")).await);
    drop(first);

    let reconnected = PgPoolOptions::new()
        .connect_with((*pool.connect_options()).clone())
        .await
        .unwrap();
    let restarted = app(reconnected, scope);
    assert_eq!(
        post(&restarted, &[FIXTURE_AUTH], RAW_BAD_RULE)
            .await
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        post(
            &restarted,
            &[FIXTURE_AUTH],
            RAW_BAD_RULE.replace("fixture-private-content", "changed")
        )
        .await
        .status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        post(
            &restarted,
            &[FIXTURE_AUTH],
            event("fixture-quarantine", 1, "RUN_STARTED").to_string()
        )
        .await
        .status(),
        StatusCode::OK
    );
    let (cursor, raw, stub, skipped): (i64, Vec<u8>, Value, bool) = sqlx::query_as(
        "SELECT r.replay_cursor,q.raw_payload,e.payload,e.processed_at IS NOT NULL
         FROM city_event_quarantine q JOIN city_events e USING(run_id,n)
         JOIN city_runs r ON r.id=q.run_id WHERE q.run_id=$1 AND q.n=2",
    )
    .bind(id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(cursor, 2);
    assert_eq!(raw, RAW_BAD_RULE.as_bytes());
    assert!(skipped);
    assert!(stub.get("document").is_none() && stub.get("bank").is_none());
    assert!(money_blocked(&pool, id, Some("BCB")).await);
    assert!(!money_blocked(&pool, id, Some("DOEL")).await);
    assert!(money_blocked(&pool, id, None).await);
}

#[ignore = "requires DATABASE_URL pointing to a disposable PostgreSQL server"]
#[sqlx::test(migrations = "./migrations")]
async fn decimal_events_work_for_each_kind_but_fractional_values_are_quarantined(pool: PgPool) {
    let scope = source("fixture-decimal");
    let app = app(pool.clone(), scope);
    let time = "2031-03-13T07:00:00Z";
    let entries = [
        (
            "BANK_JOINED",
            json!({"bank":"DOEL","name":"Synthetic institution","token":"fixture-token"}),
        ),
        (
            "RUN_STARTED",
            json!({"starts_at":time,"ends_at":"2031-03-13T08:00:00Z","seconds_per_minute":9.0}),
        ),
        (
            "MESSAGE",
            json!({"id":"note","bank":"DOEL","customer":{"id":"author","name":"Synthetic caller","accounts":[]},"text":"Synthetic report","transfer_ref":null,"attachments":[]}),
        ),
        (
            "ACTION_RESULT",
            json!({"action_id":"request","result":{"status":"APPROVED","evidence_id":"evidence","amount":12.0}}),
        ),
        (
            "CALLER_UPDATE",
            json!({"message_id":"note","info":"AMOUNT_AND_TIME","evidence_id":"evidence","text":"Synthetic reply","attachments":[]}),
        ),
        (
            "TRANSFER_SEEN",
            json!({"action_id":"watch","account_id":"fixture-account","transfer":{"ref":"trace","at":time,"dir":"IN","amount":42.0,"other_bank":"DOEL"}}),
        ),
        (
            "FREEZE_LAPSED",
            json!({"freeze_id":"freeze","account_id":"fixture-account","amount":2400.0}),
        ),
        (
            "RULE_CHANGE",
            json!({"bank":"DOEL","withdrawn":"old","document":{"id":"new","issuer":"DOEL","title":"Fixture rules","issued":"2031-03-13","effective":"2031-03-13","replaces":"old","body":"Synthetic rules","attachment":null},"freezes_under_review":[]}),
        ),
        ("RUN_ENDED", json!({})),
    ];
    let app_event = |kind, n: i64, fields: Value| {
        let mut body = event("fixture-decimal-run", n, kind);
        body["n"] = json!(n as f64);
        body.as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        body.to_string()
    };
    assert_eq!(
        post(
            &app,
            &[FIXTURE_AUTH],
            app_event("CONNECTION_CHECK", 0, json!({}))
        )
        .await
        .status(),
        StatusCode::OK
    );
    for (index, (kind, fields)) in entries.into_iter().enumerate() {
        let body = app_event(kind, index as i64 + 1, fields);
        assert_eq!(
            post(&app, &[FIXTURE_AUTH], body).await.status(),
            StatusCode::OK,
            "{kind}"
        );
    }
    let (run_id, cursor, ended): (i64, i64, bool) =
        sqlx::query_as("SELECT id,replay_cursor,ended_at IS NOT NULL FROM city_runs")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!((cursor, ended), (9, true));
    let readable: Vec<Value> = sqlx::query_scalar(
        "SELECT payload FROM city_events WHERE run_id=$1 AND processed_at IS NULL ORDER BY n",
    )
    .bind(run_id)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(readable.len(), 9);
    assert_eq!(readable[3]["result"]["amount"].as_i64(), Some(12));
    assert_eq!(readable[5]["transfer"]["amount"].as_i64(), Some(42));
    assert_eq!(readable[6]["amount"].as_i64(), Some(2400));
    assert!(!money_blocked(&pool, run_id, Some("DOEL")).await);

    for (n, body) in [
        (
            1,
            r#"{"run_id":"fixture-broken-shift","n":1,"kind":"FREEZE_LAPSED","at":"2031-03-13T07:00:00Z","freeze_id":"freeze","account_id":"fixture-account","amount":12.00000000000000001}"#,
        ),
        (
            2,
            r#"{"run_id":"fixture-broken-shift","n":2,"kind":"ACTION_RESULT","at":"2031-03-13T07:00:00Z","action_id":"request","result":{"status":"REFUSED","count":1.5}}"#,
        ),
        (
            3,
            r#"{"run_id":"fixture-broken-shift","n":3,"kind":"RUN_ENDED","at":"not a date"}"#,
        ),
        (
            4,
            r#"{"run_id":"fixture-broken-shift","n":4,"kind":"RUN_ENDED","at":"2031-03-13T08:00:00Z"}"#,
        ),
    ] {
        assert_eq!(
            post(&app, &[FIXTURE_AUTH], body).await.status(),
            StatusCode::OK,
            "{n}"
        );
    }
    let (run_id, cursor, ended): (i64, i64, bool) =
        sqlx::query_as("SELECT id,replay_cursor,ended_at IS NOT NULL FROM city_runs WHERE external_run_id='fixture-broken-shift'")
            .fetch_one(&pool).await.unwrap();
    assert_eq!((cursor, ended), (4, true));
    let quarantined: Vec<i64> =
        sqlx::query_scalar("SELECT n FROM city_event_quarantine WHERE run_id=$1 ORDER BY n")
            .bind(run_id)
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(quarantined, [1, 2, 3]);
    assert!(money_blocked(&pool, run_id, Some("DOEL")).await);
}

async fn money_blocked(pool: &PgPool, id: i64, bank: Option<&str>) -> bool {
    sqlx::query_scalar("SELECT city_money_blocked($1,$2)")
        .bind(id)
        .bind(bank)
        .fetch_one(pool)
        .await
        .unwrap()
}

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
async fn console_serves_only_built_assets_with_static_headers() {
    let app = offline();
    for (route, file, mime) in [
        ("/console", "index.html", "text/html; charset=utf-8"),
        ("/console/", "index.html", "text/html; charset=utf-8"),
        (
            "/console/app.js",
            "app.js",
            "text/javascript; charset=utf-8",
        ),
        ("/console/app.css", "app.css", "text/css; charset=utf-8"),
        ("/console/package.json", "package.json", ""),
    ] {
        let response = app
            .clone()
            .oneshot(Request::get(route).body(Body::empty()).unwrap())
            .await
            .unwrap();
        let expected = (!mime.is_empty())
            .then(|| std::fs::read(format!("console/dist/{file}")).ok())
            .flatten();
        let Some(expected) = expected else {
            assert_eq!(response.status(), StatusCode::NOT_FOUND, "{route}");
            continue;
        };
        assert_eq!(response.status(), StatusCode::OK, "{route}");
        assert_eq!(response.headers()[header::CONTENT_TYPE], mime);
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-cache");
        assert_eq!(
            response.headers()[header::X_CONTENT_TYPE_OPTIONS],
            "nosniff"
        );
        assert!(!response.headers().contains_key(header::LOCATION));
        let body = to_bytes(response.into_body(), expected.len())
            .await
            .unwrap();
        assert_eq!(body.as_ref(), expected, "{route}");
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
        r#"{"n":1,"kind":"BANK_JOINED"}"#.to_owned(),
        r#"{"run_id":"fixture-shift","n":1.00000000000000001,"kind":"RUN_ENDED"}"#.to_owned(),
        r#"{"run_id":"fixture-shift","n":"1","kind":"RUN_ENDED"}"#.to_owned(),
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
