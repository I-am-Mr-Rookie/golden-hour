use axum::{Json, Router, extract::Request, http::StatusCode};
use serde_json::{Value, json};
use sqlx::{ConnectOptions, PgPool};
use std::{
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

#[ignore = "requires disposable PostgreSQL"]
#[sqlx::test(migrations = "./migrations")]
async fn panel_case_open_504_no_effect(pool: PgPool) {
    open_after_504(pool, false).await;
}

#[ignore = "requires disposable PostgreSQL"]
#[sqlx::test(migrations = "./migrations")]
async fn panel_case_open_504_applied(pool: PgPool) {
    open_after_504(pool, true).await;
}

async fn open_after_504(pool: PgPool, applied: bool) {
    let posts = Arc::new(std::sync::Mutex::new(Vec::new()));
    let captured = posts.clone();
    let fixture = Router::new().fallback(move |request: Request| {
        let posts = captured.clone();
        async move {
            let path = request.uri().path().to_owned();
            if path.ends_with("/cases") {
                let key = request.headers()["Idempotency-Key"].clone();
                let bytes = axum::body::to_bytes(request.into_body(), 5000).await.unwrap();
                let mut posts = posts.lock().unwrap();
                posts.push((key, bytes));
                if posts.len() == 1 {
                    return (StatusCode::GATEWAY_TIMEOUT, Json(json!({"error":"BANK_TIMEOUT"})));
                }
                return (StatusCode::CREATED, Json(json!({"case_id":format!("fixture-case-{}",posts.len())})));
            }
            let body = if path.ends_with("/inbox") {
                json!({"events":[]})
            } else if path.ends_with("/actions") {
                json!({"action_id":"fixture-ask","ready_at":"2040-05-01T10:01:00Z"})
            } else {
                let mut cases = Vec::new();
                if applied && !posts.lock().unwrap().is_empty() {
                    cases.push(snapshot_case("fixture-case-1", false));
                }
                json!({"run_id":"fixture-run","status":"RUNNING","at":"2040-05-01T10:00:00Z",
                    "ends_at":"2040-05-01T11:00:00Z","messages":["fixture-message","unrelated"],"cases":cases})
            };
            (StatusCode::OK, Json(body))
        }
    });
    let (process, server, send) = start_fixture(&pool, fixture).await;

    let msg3 = json!({"run_id":"fixture-run","n":3,"kind":"MESSAGE",
        "at":"2040-05-01T10:00:00Z","id":"unrelated","bank":"DOEL",
        "customer":{"id":"fixture-next","name":"Synthetic","accounts":[]},
        "text":"My payment was not authorized.","attachments":[],"transfer_ref":null});
    if !applied {
        assert!(send(msg3).send().await.unwrap().status().is_success());
    }
    tokio::time::sleep(Duration::from_secs(4)).await;
    let counts: (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM engine_cases),
                (SELECT count(*) FROM city_events WHERE processed_at IS NULL)",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let posts = posts.lock().unwrap();
    assert_eq!(counts, (if applied { 1 } else { 2 }, 0));
    assert_eq!(posts.len(), if applied { 1 } else { 3 });
    if !applied {
        assert_eq!(posts[0], posts[1]);
        assert_ne!(posts[1].0, posts[2].0);
    }
    drop(process);
    server.abort();
}

#[ignore = "requires disposable PostgreSQL"]
#[sqlx::test(migrations = "./migrations")]
async fn panel_close_504_no_effect(pool: PgPool) {
    close_after_504(pool, false).await;
}

#[ignore = "requires disposable PostgreSQL"]
#[sqlx::test(migrations = "./migrations")]
async fn panel_close_504_applied(pool: PgPool) {
    close_after_504(pool, true).await;
}

async fn close_after_504(pool: PgPool, applied: bool) {
    let opened = Arc::new(AtomicBool::new(false));
    let posts = Arc::new(std::sync::Mutex::new(Vec::new()));
    let captured = posts.clone();
    let fixture = Router::new().fallback(move |request: Request| {
        let opened = opened.clone();
        let posts = captured.clone();
        async move {
            let path = request.uri().path().to_owned();
            if path.ends_with("/cases") {
                opened.store(true, Ordering::SeqCst);
                return (StatusCode::CREATED, Json(json!({"case_id":"fixture-case"})));
            }
            let body = if path.ends_with("/inbox") {
                json!({"events":[]})
            } else if path.ends_with("/actions") {
                json!({"action_id":"fixture-ask","ready_at":"2040-05-01T10:01:00Z"})
            } else if path.ends_with("/cases/fixture-case/close") {
                let key = request.headers()["Idempotency-Key"].clone();
                let bytes = axum::body::to_bytes(request.into_body(), 5000)
                    .await
                    .unwrap();
                let request: Value = serde_json::from_slice(&bytes).unwrap();
                assert_eq!(request["outcome"], "REJECTED");
                let mut posts = posts.lock().unwrap();
                posts.push((key, bytes));
                if posts.len() == 1 {
                    return (
                        StatusCode::GATEWAY_TIMEOUT,
                        Json(json!({"error":"BANK_TIMEOUT"})),
                    );
                }
                json!({"case_id":"fixture-case","outcome":"REJECTED"})
            } else {
                let mut cases = Vec::new();
                if opened.load(Ordering::SeqCst) {
                    let closed = posts.lock().unwrap().len() > usize::from(!applied);
                    cases.push(snapshot_case("fixture-case", closed));
                }
                json!({"run_id":"fixture-run","status":"RUNNING","at":"2040-05-01T10:00:00Z",
                    "ends_at":"2040-05-01T11:00:00Z","messages":["fixture-message"],"cases":cases})
            };
            (StatusCode::OK, Json(body))
        }
    });
    let (process, server, send) = start_fixture(&pool, fixture).await;
    within(|| async {
        sqlx::query_scalar::<_, bool>("SELECT EXISTS (SELECT 1 FROM engine_cases)")
            .fetch_one(&pool)
            .await
            .unwrap()
    })
    .await;
    let update = json!({"run_id":"fixture-run","n":3,"kind":"CALLER_UPDATE","at":"2040-05-01T10:59:00Z",
        "message_id":"fixture-message","info":"TRANSACTION_ID","evidence_id":"ST-fixture-later",
        "text":"synthetic private update","attachments":[]});
    assert!(send(update).send().await.unwrap().status().is_success());

    tokio::time::sleep(Duration::from_secs(4)).await;
    let closed: bool = sqlx::query_scalar("SELECT closed FROM engine_cases")
        .fetch_one(&pool)
        .await
        .unwrap();
    let posts = posts.lock().unwrap();
    assert!(closed, "case stayed open after {} close POSTs", posts.len());
    assert_eq!(posts.len(), if applied { 1 } else { 2 });
    if !applied {
        assert_eq!(posts[0], posts[1]);
    }
    drop(process);
    server.abort();
}

fn snapshot_case(id: &str, closed: bool) -> Value {
    json!({"case_id":id,"opened_at":"2040-05-01T10:00:00Z",
        "closed_at":closed.then_some("2040-05-01T10:59:00Z"),
        "outcome":closed.then_some("REJECTED"),"message_ids":["fixture-message"],
        "action_ids":[],"freeze_ids":[]})
}

async fn start_fixture(
    pool: &PgPool,
    fixture: Router,
) -> (
    Process,
    tokio::task::JoinHandle<()>,
    impl Fn(Value) -> reqwest::RequestBuilder,
) {
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let fixture_url = format!("http://{}", socket.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(socket, fixture).await.unwrap() });
    let port_probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = port_probe.local_addr().unwrap().port();
    drop(port_probe);
    let start = || {
        Process(
            Command::new(env!("CARGO_BIN_EXE_golden-hour"))
                .env(
                    "DATABASE_URL",
                    pool.connect_options().to_url_lossy().as_str(),
                )
                .env("CITY_URL", &fixture_url)
                .env("CITY_KEY", "synthetic-local-only")
                .env("CITY_INSTANCE", "synthetic-engine")
                .env("PORT", port.to_string())
                .env_remove("OPENAI_API_KEY")
                .spawn()
                .unwrap(),
        )
    };
    let client = reqwest::Client::new();
    let url = format!("http://127.0.0.1:{port}/events");
    let ready = format!("http://127.0.0.1:{port}/readyz");
    let event_client = client.clone();
    let send = move |body: Value| {
        event_client
            .post(&url)
            .bearer_auth("synthetic-local-only")
            .json(&body)
    };
    let started = json!({"run_id":"fixture-run","n":1,"kind":"RUN_STARTED",
        "at":"2040-05-01T10:00:00Z","starts_at":"2040-05-01T10:00:00Z",
        "ends_at":"2040-05-01T11:00:00Z","seconds_per_minute":9.0});
    let message = json!({"run_id":"fixture-run","n":2,"kind":"MESSAGE",
        "at":"2040-05-01T10:00:00Z","id":"fixture-message","bank":"DOEL",
        "customer":{"id":"fixture-caller","name":"Synthetic caller","accounts":[]},
        "text":"I did not authorize a transfer.","attachments":[],"transfer_ref":null});
    let process = start();
    within(|| async {
        send(message.clone())
            .send()
            .await
            .is_ok_and(|r| r.status().is_success())
    })
    .await;
    let pending: Option<bool> =
        sqlx::query_scalar("SELECT processed_at IS NULL FROM city_events WHERE n=2")
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(pending, Some(true));
    drop(process);
    let process = start();
    within(|| async {
        send(started.clone())
            .send()
            .await
            .is_ok_and(|r| r.status().is_success())
    })
    .await;
    assert!(send(message).send().await.unwrap().status().is_success());
    assert_eq!(client.get(&ready).send().await.unwrap().status(), 503);
    sqlx::query("INSERT INTO hydration_activation(singleton,city_url,city_instance,digest,ready) VALUES(true,$1,$2,repeat('0',64),true)")
        .bind(&fixture_url).bind("synthetic-engine").execute(pool).await.unwrap();
    assert_eq!(client.get(&ready).send().await.unwrap().status(), 200);
    (process, server, send)
}

struct Process(std::process::Child);
impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

async fn within<F, Fut>(mut predicate: F)
where
    F: FnMut() -> Fut,
    Fut: Future<Output = bool>,
{
    tokio::time::timeout(Duration::from_secs(8), async {
        while !predicate().await {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("engine did not reach expected state");
}
