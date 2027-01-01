#[allow(dead_code)]
#[path = "../src/city.rs"]
mod city;
#[allow(dead_code)]
#[path = "../src/intake.rs"]
mod intake;
#[allow(dead_code)]
#[path = "../src/replay.rs"]
mod replay;

use axum::{Router, body::Body, extract::Request, http::StatusCode, response::Response};
use city::{ActionRequest, CityClient, Error};
use intake::{Ingested, Source, ingest};
use serde_json::{Value, json};
use sqlx::PgPool;
use std::{future::Future, sync::Arc, time::Duration};
use tokio::{net::TcpListener, sync::Mutex, task::JoinSet, time::Instant};

const FIXTURE_KEY: &str = "synthetic-fixture-only";
const EXTERNAL: &str = "fixture-run-a";
const AT: &str = "2040-01-02T03:04:05+00:00";

type Calls = Arc<Mutex<Vec<Call>>>;

struct Call {
    target: String,
    at: Instant,
    authorization_ok: bool,
    key: Option<String>,
    body: Value,
}

async fn fixture<F, Fut>(handle: F) -> (String, Calls)
where
    F: Fn(usize, String) -> Fut + Clone + Send + Sync + 'static,
    Fut: Future<Output = Response> + Send,
{
    let calls = Calls::default();
    let sink = calls.clone();
    let route = Router::new().fallback(move |request: Request| {
        let handle = handle.clone();
        let sink = sink.clone();
        async move {
            let (parts, body) = request.into_parts();
            let target = parts.uri.to_string();
            let authorization_ok = parts
                .headers
                .get("authorization")
                .and_then(|value| value.to_str().ok())
                .is_some_and(|value| value.strip_prefix("Bearer ") == Some(FIXTURE_KEY));
            let key = parts
                .headers
                .get("idempotency-key")
                .map(|v| v.to_str().unwrap().to_owned());
            let bytes = axum::body::to_bytes(body, 4096).await.unwrap();
            let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
            let count = {
                let mut calls = sink.lock().await;
                calls.push(Call {
                    target: target.clone(),
                    at: Instant::now(),
                    authorization_ok,
                    key,
                    body,
                });
                calls.len()
            };
            handle(count, target).await
        }
    });
    let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", socket.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(socket, route).await.unwrap() });
    (url, calls)
}

fn response(status: StatusCode, body: Value) -> Response {
    Response::builder()
        .status(status)
        .body(Body::from(body.to_string()))
        .unwrap()
}

fn envelope(external: &str, n: i64, kind: &str, fields: Value) -> Value {
    let mut event = json!({ "run_id": external, "n": n, "kind": kind, "at": AT });
    event
        .as_object_mut()
        .unwrap()
        .extend(fields.as_object().unwrap().clone());
    event
}

fn join(external: &str, n: i64, bank: &str) -> Value {
    envelope(
        external,
        n,
        "BANK_JOINED",
        json!({"bank":bank,"name":"Fixture institution","token":"synthetic-offer"}),
    )
}

async fn store(pool: &PgPool, source: &Source, event: Value) -> i64 {
    let Ingested::Event { run_id, .. } = ingest(pool, source, event).await.unwrap() else {
        panic!("expected durable event");
    };
    run_id
}

fn source(url: String, instance: &str) -> Source {
    Source {
        city_url: url,
        city_instance: instance.into(),
    }
}

#[ignore = "requires DATABASE_URL pointing to a disposable PostgreSQL server"]
#[sqlx::test(migrations = "./migrations")]
async fn retries_429_on_original_key_and_never_follows_redirect(pool: PgPool) {
    let (other, leaked) = fixture(|_, _| async { response(StatusCode::OK, json!({})) }).await;
    let (url, requests) = fixture(move |n, _| {
        let other = other.clone();
        async move {
            match n {
                1 => response(StatusCode::TOO_MANY_REQUESTS, json!({"error":"SLOW_DOWN"})),
                2 => response(
                    StatusCode::ACCEPTED,
                    json!({"action_id":"fixture-action","ready_at":AT}),
                ),
                _ => Response::builder()
                    .status(StatusCode::TEMPORARY_REDIRECT)
                    .header("location", format!("{other}/should-not-arrive"))
                    .body(Body::empty())
                    .unwrap(),
            }
        }
    })
    .await;
    let source = source(url, "fixture-primary");
    let id = store(&pool, &source, join(EXTERNAL, 1, "BCB")).await;
    let client = CityClient::new(pool, source, FIXTURE_KEY).unwrap();
    let run = client.run(id).await.unwrap();
    let request = ActionRequest::ListRequests;
    assert_eq!(
        run.action("review-intent", "fixture-case", &request)
            .await
            .unwrap()
            .action_id,
        "fixture-action"
    );
    assert!(run.transfer("fixture-transfer").await.is_err());
    let calls = requests.lock().await;
    assert_eq!(calls.len(), 3);
    assert!(calls.iter().all(|call| call.authorization_ok));
    assert_eq!(
        calls[0].target,
        "/v1/runs/fixture-run-a/cases/fixture-case/actions"
    );
    assert!(calls[0].key.is_some() && calls[0].key == calls[1].key);
    assert_eq!(calls[1].body, json!({"type":"LIST_REQUESTS"}));
    assert!(calls[1].at.duration_since(calls[0].at) >= Duration::from_millis(90));
    assert!(leaked.lock().await.is_empty());
}

#[ignore = "requires DATABASE_URL pointing to a disposable PostgreSQL server"]
#[sqlx::test(migrations = "./migrations")]
async fn enforces_sliding_window_across_clients_without_throttling_other_scopes(pool: PgPool) {
    let (url, calls) = fixture(|_, target| async move {
        if target.starts_with("/v1/documents?") {
            response(
                StatusCode::OK,
                json!({"total":0,"limit":20,"offset":0,"next":null,"documents":[]}),
            )
        } else {
            response(StatusCode::OK, json!({"events":[]}))
        }
    })
    .await;
    let source = source(url, "fixture-concurrent");
    let first = store(&pool, &source, join(EXTERNAL, 1, "BCB")).await;
    let second = store(&pool, &source, join("fixture-run-b", 1, "BCB")).await;
    let one = CityClient::new(pool.clone(), source.clone(), FIXTURE_KEY).unwrap();
    let two = CityClient::new(pool, source, FIXTURE_KEY).unwrap();
    let a = one.run(first).await.unwrap();
    let b = two.run(first).await.unwrap();
    let mut requests = JoinSet::new();
    for idx in 0..12 {
        let run = if idx % 2 == 0 { a.clone() } else { b.clone() };
        requests.spawn(async move {
            run.inbox(0).await.unwrap();
        });
    }
    two.run(second).await.unwrap().inbox(0).await.unwrap();
    two.documents(&city::DocumentQuery {
        limit: Some(20),
        ..Default::default()
    })
    .await
    .unwrap();
    while let Some(result) = requests.join_next().await {
        result.unwrap();
    }
    let calls = calls.lock().await;
    let a: Vec<_> = calls
        .iter()
        .filter(|c| c.target.contains(EXTERNAL))
        .collect();
    assert_eq!(a.len(), 12);
    assert!(a[10].at.duration_since(a[0].at) >= Duration::from_millis(980));
    assert!(a[11].at.duration_since(a[1].at) >= Duration::from_millis(980));
    assert!(
        calls
            .iter()
            .find(|c| c.target.contains("fixture-run-b"))
            .unwrap()
            .at
            < a[10].at
    );
    assert!(
        calls
            .iter()
            .find(|c| c.target.starts_with("/v1/documents?"))
            .unwrap()
            .at
            < a[10].at
    );
}

#[ignore = "requires DATABASE_URL pointing to a disposable PostgreSQL server"]
#[sqlx::test(migrations = "./migrations")]
async fn timeout_is_ambiguous_and_restart_can_only_repeat_the_same_action_intent(pool: PgPool) {
    let (url, calls) = fixture(|n, _| async move {
        if n == 1 {
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
        response(
            StatusCode::ACCEPTED,
            json!({"action_id":"fixture-recovered","ready_at":AT}),
        )
    })
    .await;
    let source = source(url, "fixture-action-restart");
    let id = store(&pool, &source, join(EXTERNAL, 1, "BCB")).await;
    let client = CityClient::new(pool.clone(), source.clone(), FIXTURE_KEY).unwrap();
    let run = client.run(id).await.unwrap();
    let request = ActionRequest::ListRequests;
    assert!(matches!(
        run.action("same-intent", "fixture-case", &request).await,
        Err(Error::Ambiguous)
    ));
    assert_eq!(calls.lock().await.len(), 1);
    drop((run, client));

    let run = CityClient::new(pool, source, FIXTURE_KEY)
        .unwrap()
        .run(id)
        .await
        .unwrap();
    assert!(matches!(
        run.action("same-intent", "different-fixture-case", &request)
            .await,
        Err(Error::IntentConflict)
    ));
    assert_eq!(
        run.action("same-intent", "fixture-case", &request)
            .await
            .unwrap()
            .action_id,
        "fixture-recovered"
    );
    assert_eq!(
        run.action("same-intent", "fixture-case", &request)
            .await
            .unwrap()
            .action_id,
        "fixture-recovered"
    );
    let calls = calls.lock().await;
    assert_eq!(calls.len(), 2);
    assert!(calls[0].key.is_some() && calls[0].key == calls[1].key);
}

#[ignore = "requires DATABASE_URL pointing to a disposable PostgreSQL server"]
#[sqlx::test(migrations = "./migrations")]
async fn bank_outage_then_restart_fills_gap_without_repeating_delivered_joins(pool: PgPool) {
    let gap = envelope(
        EXTERNAL,
        2,
        "RUN_STARTED",
        json!({"starts_at":AT,"ends_at":"2040-01-02T03:34:05+00:00","seconds_per_minute":9}),
    );
    let message = |n| {
        envelope(
            EXTERNAL,
            n,
            "MESSAGE",
            json!({
                "id": format!("fixture-message-{n}"), "bank": "BCB", "text": "Synthetic report",
                "customer": {"id":"fixture-caller","name":"Fixture caller","accounts":[]},
                "transfer_ref": null, "attachments": []
            }),
        )
    };
    let remote = json!({"events":[message(3), gap, join(EXTERNAL, 1, "BCB")]});
    let final_gap = json!({"events":[envelope(EXTERNAL, 4, "RULE_CHANGE", json!({"bank":"BCB","document":"unreadable"}))]});
    let (url, calls) = fixture(move |n, target| {
        let remote = remote.clone();
        let final_gap = final_gap.clone();
        async move {
            if target.ends_with("/banks/BCB/connect") {
                if n == 1 {
                    response(
                        StatusCode::SERVICE_UNAVAILABLE,
                        json!({"error":"BANK_UNAVAILABLE"}),
                    )
                } else {
                    response(StatusCode::OK, json!({"bank":"BCB","connected":true}))
                }
            } else if target.ends_with("?after=1") {
                response(StatusCode::OK, remote)
            } else if target.ends_with("?after=3") {
                response(StatusCode::OK, final_gap)
            } else {
                response(StatusCode::OK, json!({"events":[]}))
            }
        }
    })
    .await;
    let source = source(url.clone(), "fixture-first-container");
    let other_source = Source {
        city_url: url,
        city_instance: "fixture-new-container".into(),
    };
    let old = store(&pool, &source, join(EXTERNAL, 1, "BCB")).await;
    let fresh = store(&pool, &other_source, join(EXTERNAL, 1, "DOEL")).await;
    let second_origin = Source {
        city_url: "http://127.0.0.1:1".into(),
        city_instance: source.city_instance.clone(),
    };
    let other_origin = store(&pool, &second_origin, join(EXTERNAL, 1, "NEON")).await;
    store(&pool, &source, message(3)).await;
    store(&pool, &source, join(EXTERNAL, 1, "BCB")).await;
    assert_ne!(old, fresh);
    assert_ne!(old, other_origin);

    let client = CityClient::new(pool.clone(), source.clone(), FIXTURE_KEY).unwrap();
    assert!(client.run(fresh).await.is_err());
    assert!(client.run(other_origin).await.is_err());
    let run = client.run(old).await.unwrap();
    replay::connect_pending(&run).await.unwrap();
    assert_eq!(calls.lock().await.len(), 1);
    drop((run, client));
    // Advance the persisted retry schedule without waiting for the worker's outage backoff.
    sqlx::query("UPDATE city_writes SET retry_at = clock_timestamp() WHERE run_id = $1")
        .bind(old)
        .execute(&pool)
        .await
        .unwrap();
    let run = CityClient::new(pool.clone(), source.clone(), FIXTURE_KEY)
        .unwrap()
        .run(old)
        .await
        .unwrap();
    replay::connect_pending(&run).await.unwrap();
    replay::catch_up(&run).await.unwrap();
    replay::connect_pending(&run).await.unwrap();
    store(
        &pool,
        &source,
        envelope(EXTERNAL, 5, "RUN_ENDED", json!({})),
    )
    .await;
    assert_eq!(cursor(&pool, old).await, (3, false));
    replay::catch_up(&run).await.unwrap();
    assert_eq!(cursor(&pool, old).await, (5, true));

    let calls = calls.lock().await;
    assert_eq!(
        calls
            .iter()
            .filter(|c| c.target.ends_with("/connect"))
            .count(),
        2
    );
    assert!(calls[0].key.is_some() && calls[0].key == calls[1].key);
    assert_eq!(calls[0].body, json!({"token":"synthetic-offer"}));
    assert_eq!(calls[2].target, "/v1/runs/fixture-run-a/inbox?after=1");
    assert_eq!(calls[3].target, "/v1/runs/fixture-run-a/inbox?after=3");
    let rows: Vec<(i64, bool)> = sqlx::query_as(
        "SELECT n, processed_at IS NULL FROM city_events WHERE run_id=$1 ORDER BY n",
    )
    .bind(old)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        rows,
        [(1, true), (2, true), (3, true), (4, false), (5, true)]
    );
    let raw: Vec<u8> =
        sqlx::query_scalar("SELECT raw_payload FROM city_event_quarantine WHERE run_id=$1 AND n=4")
            .bind(old)
            .fetch_one(&pool)
            .await
            .unwrap();
    let event: Value = serde_json::from_slice(&raw).unwrap();
    assert_eq!(event["document"], "unreadable");
}

async fn cursor(pool: &PgPool, run_id: i64) -> (i64, bool) {
    sqlx::query_as("SELECT replay_cursor, ended_at IS NOT NULL FROM city_runs WHERE id=$1")
        .bind(run_id)
        .fetch_one(pool)
        .await
        .unwrap()
}

#[ignore = "requires DATABASE_URL pointing to a disposable PostgreSQL server"]
#[sqlx::test(migrations = "./migrations")]
async fn ambiguous_reply_is_not_repeated_and_oversized_success_is_rejected(pool: PgPool) {
    let (url, calls) = fixture(|_, target| async move {
        if target.ends_with("/reply") {
            response(StatusCode::GATEWAY_TIMEOUT, json!({"error":"BANK_TIMEOUT"}))
        } else {
            Response::builder()
                .status(StatusCode::OK)
                .body(Body::from(vec![0; 8 * 1024 * 1024 + 1]))
                .unwrap()
        }
    })
    .await;
    let source = source(url, "fixture-reply");
    let id = store(&pool, &source, join(EXTERNAL, 1, "BCB")).await;
    for _ in 0..2 {
        let run = CityClient::new(pool.clone(), source.clone(), FIXTURE_KEY)
            .unwrap()
            .run(id)
            .await
            .unwrap();
        assert!(matches!(
            run.reply("reply-intent", "fixture-message", "Synthetic reply")
                .await,
            Err(Error::Ambiguous)
        ));
    }
    let run = CityClient::new(pool, source, FIXTURE_KEY)
        .unwrap()
        .run(id)
        .await
        .unwrap();
    assert!(matches!(run.inbox(0).await, Err(Error::TooLarge)));
    let calls = calls.lock().await;
    assert_eq!(calls.len(), 2);
    assert!(calls[0].key.is_some());
    assert!(calls[1].key.is_none());
}

#[ignore = "requires DATABASE_URL pointing to a disposable PostgreSQL server"]
#[sqlx::test(migrations = "./migrations")]
async fn startup_worker_delivers_existing_joins_for_two_active_runs(pool: PgPool) {
    let (url, calls) = fixture(|_, target| async move {
        if target.ends_with("/connect") {
            response(StatusCode::OK, json!({"bank":"BCB","connected":true}))
        } else {
            response(StatusCode::OK, json!({"events":[]}))
        }
    })
    .await;
    let source = source(url, "fixture-restart");
    let one = store(&pool, &source, join(EXTERNAL, 1, "BCB")).await;
    let two = store(&pool, &source, join("fixture-run-b", 1, "BCB")).await;
    let worker = tokio::spawn(replay::worker(
        CityClient::new(pool.clone(), source, FIXTURE_KEY).unwrap(),
    ));
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let delivered: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM city_writes WHERE run_id IN ($1,$2) AND state='finished'",
            )
            .bind(one)
            .bind(two)
            .fetch_one(&pool)
            .await
            .unwrap();
            if delivered == 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    worker.abort();
    let _ = worker.await;
    let calls = calls.lock().await;
    let mut joins = calls
        .iter()
        .filter(|call| call.target.ends_with("/connect"));
    let a = joins.next().unwrap();
    let b = joins.next().unwrap();
    assert!(joins.next().is_none());
    assert_ne!(a.target, b.target);
    assert!(a.key.is_some() && b.key.is_some());
    assert!(a.key != b.key);
}
