use axum::{Json, Router, extract::Request};
use serde_json::{Value, json};
use sqlx::{ConnectOptions, PgPool};
use std::{
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

#[ignore = "requires disposable PostgreSQL"]
#[sqlx::test(migrations = "./migrations")]
async fn ordered_duplicate_events_open_one_case_and_close_after_restart(pool: PgPool) {
    let opened = Arc::new(AtomicUsize::new(0));
    let captured = opened.clone();
    let actions = Arc::new(AtomicUsize::new(0));
    let captured_actions = actions.clone();
    let fixture = Router::new().fallback(move |request: Request| {
        let opened = captured.clone();
        let actions = captured_actions.clone();
        async move {
            let path = request.uri().path().to_owned();
            let freeze=json!({"freeze_id":"fixture-freeze","account_id":"BC-synthetic","amount":4,
                "kind":"TEMPORARY","status":"ACTIVE","basis":"synthetic-policy"});
            if path.ends_with("/cases") {
                opened.fetch_add(1, Ordering::SeqCst);
                return (axum::http::StatusCode::CREATED, Json(json!({"case_id":"fixture-case"}))); 
            }
            let json = if path.ends_with("/inbox") { json!({"events":[]}) }
            else if path.ends_with("/close") { json!({"case_id":"fixture-case","outcome":"REJECTED"}) }
            else if path.ends_with("/actions") {
                let bytes=axum::body::to_bytes(request.into_body(), 5000).await.unwrap();
                let body:Value=serde_json::from_slice(&bytes).unwrap();
                match body["type"].as_str() {
                    Some("ASK_CALLER")=>(),
                    Some("REQUEST_FREEZE")=>assert_eq!(body["amount"],7),
                    Some("CONFIRM_FREEZE")=>assert_eq!(body["freeze_id"],"fixture-freeze"),
                    _=>panic!("fixture received an unauthorized action"),
                }
                let n = actions.fetch_add(1, Ordering::SeqCst);
                json!({"action_id":format!("fixture-action-{n}"),"ready_at":"2040-05-01T10:01:00Z"})
            }
            else if path.ends_with("/accounts/BC-synthetic/transfers") {json!({"account_id":"BC-synthetic","transfers":[]})}
            else if path.ends_with("/accounts/BC-synthetic") {json!({"account_id":"BC-synthetic","bank":"BCB",
                "type":"PERSONAL","opened":"2040-01-01","monthly":[],"view":"FULL","customer_id":"fixture-customer",
                "owner":"Synthetic","phone":"","balance":12,"freezes":[freeze]})}
            else if path.ends_with("/freezes/fixture-freeze"){freeze}
            else { json!({"run_id":"fixture-run","status":"RUNNING","at":"2040-05-01T10:00:00Z","ends_at":"2040-05-01T11:00:00Z","messages":[],"cases":[]}) };
            (axum::http::StatusCode::OK, Json(json))
        }
    });
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let fixture_url = format!("http://{}", socket.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(socket, fixture).await.unwrap() });
    let card = json!({"meta":{"id":"synthetic-policy","issuer":"BCB","title":"Fixture policy","issued":"2040-01-01","effective":"2040-01-01"},
        "extraction":{"kind":"MANUAL",
            "permanent":{"quote":"Trace required.","rule":{"evidence":["TRACE"],"additional":[],"split":"ONE_PER_CASE_ACCOUNT"}},
            "confirm":{"quote":"Trace required.","rule":{"evidence":["TRACE"],"additional":[],"before_expiry":false}},
            "release":{"quote":"Bank check required.","rule":{"evidence":["ACCOUNT_CHECK"],"conditions":[]}}}});
    sqlx::query("INSERT INTO rule_cards(scope,source_hash,issuer,document_id,card,cache_version) VALUES('',sha256('fixture'::bytea),'BCB','synthetic-policy',$1,1)")
        .bind(card).execute(&pool).await.unwrap();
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
    let send = |body: Value| {
        client
            .post(&url)
            .bearer_auth("synthetic-local-only")
            .json(&body)
            .send()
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
            .await
            .is_ok_and(|r| r.status().is_success())
    })
    .await;
    let pending: Option<bool> =
        sqlx::query_scalar("SELECT processed_at IS NULL FROM city_events WHERE n=2")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(pending, Some(true));
    drop(process);
    let process = start();
    within(|| async {
        send(started.clone())
            .await
            .is_ok_and(|r| r.status().is_success())
    })
    .await;
    assert!(send(message).await.unwrap().status().is_success());
    assert_eq!(client.get(&ready).send().await.unwrap().status(), 503);
    assert_eq!(opened.load(Ordering::SeqCst), 0);
    sqlx::query("INSERT INTO hydration_activation(singleton,city_url,city_instance,digest,ready) VALUES(true,$1,$2,repeat('0',64),true)")
        .bind(&fixture_url).bind("synthetic-engine").execute(&pool).await.unwrap();
    assert_eq!(client.get(&ready).send().await.unwrap().status(), 200);
    within(|| async { opened.load(Ordering::SeqCst) > 0 }).await;
    within(|| async {
        sqlx::query_scalar::<_, bool>("SELECT processed_at IS NOT NULL FROM city_events WHERE n=2")
            .fetch_one(&pool)
            .await
            .unwrap()
    })
    .await;
    within(|| async { actions.load(Ordering::SeqCst) == 2 }).await;
    within(|| async {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM engine_actions WHERE state='pending'")
            .fetch_one(&pool)
            .await
            .unwrap()
            == 2
    })
    .await;
    let money = json!([{"ref":"TX-synthetic","from":"BC-origin","to":"BC-synthetic","from_bank":"BCB","to_bank":"BCB"}]);
    sqlx::query("UPDATE engine_cases SET state=jsonb_set(state,'{record,money}',$1)")
        .bind(money)
        .execute(&pool)
        .await
        .unwrap();
    for (purpose, kind, amount) in [
        ("oversized", "REQUEST_FREEZE", 11),
        ("eligible", "REQUEST_FREEZE", 7),
        ("confirmation", "CONFIRM_FREEZE", 4),
        ("unverified-release", "RELEASE_FREEZE", 4),
    ] {
        let evidence = if kind == "RELEASE_FREEZE" {
            "BC-synthetic"
        } else {
            "TX-synthetic"
        };
        let request = json!({"type":kind,"account_id":"BC-synthetic","amount":amount,"basis":"synthetic-policy",
            "retained":11,"freeze_id":"fixture-freeze","evidence":[evidence],"checked_at":"2040-05-01T10:00:00Z"});
        sqlx::query("INSERT INTO engine_actions(case_id,purpose,bank,request) SELECT id,$1,'BCB',$2 FROM engine_cases")
            .bind(purpose).bind(request).execute(&pool).await.unwrap();
    }
    within(|| async {
        sqlx::query_scalar::<_,i64>("SELECT count(*) FROM engine_actions WHERE (purpose IN ('oversized','unverified-release') AND state='done')
            OR (purpose IN ('eligible','confirmation') AND state='pending')")
            .fetch_one(&pool).await.unwrap()==4
    }).await;
    assert_eq!(actions.load(Ordering::SeqCst), 4);
    drop(process);

    let process = start();
    let result = json!({"run_id":"fixture-run","n":3,"kind":"ACTION_RESULT",
        "at":"2040-05-01T10:01:00Z","action_id":"fixture-action-1",
        "result":{"status":"AVAILABLE","evidence_id":"ST-fixture","text":"synthetic private answer","attachments":[]}});
    let accepted = json!({"run_id":"fixture-run","n":4,"kind":"ACTION_RESULT","at":"2040-05-01T10:02:00Z",
        "action_id":"fixture-action-2","result":{"status":"ACCEPTED","freeze_id":"fixture-freeze","kind":"TEMPORARY"}});
    let update = json!({"run_id":"fixture-run","n":5,"kind":"CALLER_UPDATE","at":"2040-05-01T10:59:00Z",
        "message_id":"fixture-message","info":"TRANSACTION_ID","evidence_id":"ST-fixture-later","text":"synthetic private update","attachments":[]});
    within(|| async {
        send(result.clone())
            .await
            .is_ok_and(|r| r.status().is_success())
    })
    .await;
    assert!(send(accepted).await.unwrap().status().is_success());
    assert!(send(update).await.unwrap().status().is_success());
    within(|| async {
        sqlx::query_scalar::<_, bool>("SELECT record->>'status' = 'CLOSED' FROM case_records")
            .fetch_one(&pool)
            .await
            .unwrap()
    })
    .await;
    let record: Value = sqlx::query_scalar("SELECT record FROM case_records")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(record["outcome"], "REJECTED");
    assert_eq!(record["freezes"][0]["at"], "2040-05-01T10:02:00Z");
    assert_eq!(record["cash_out"], 0);
    assert!(
        record["steps"]
            .as_array()
            .unwrap()
            .iter()
            .any(|step| step["result"] == "AVAILABLE")
    );
    assert!(!record.to_string().contains("synthetic private"));
    assert_eq!(actions.load(Ordering::SeqCst), 4);
    assert_eq!(opened.load(Ordering::SeqCst), 1);
    drop(process);
    server.abort();
}

#[ignore = "requires disposable PostgreSQL"]
#[sqlx::test(migrations = "./migrations")]
async fn late_replay_uses_independent_city_clocks_and_restart_does_not_act_after_end(pool: PgPool) {
    #[derive(Default)]
    struct Activity {
        reads: AtomicUsize,
        opened: AtomicUsize,
        actions: AtomicUsize,
        closed: AtomicUsize,
    }
    let activity = Arc::new([Activity::default(), Activity::default()]);
    let stopped = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let captures = (activity.clone(), stopped.clone());
    let fixture = Router::new().fallback(move |request: Request| {
        let (activity, stopped) = captures.clone();
        async move {
            let path = request.uri().path();
            let (id, calls, at) = if path.contains("/late-one") {
                ("late-one", &activity[0], "2040-05-01T10:58:00Z")
            } else {
                ("late-two", &activity[1], "2040-05-01T10:55:43Z")
            };
            let ended = stopped.load(Ordering::SeqCst);
            let response = if path.ends_with("/inbox") {
                if request.uri().query() == Some("after=0") {
                    json!({"events":[{"run_id":id,"n":1,"kind":"RUN_STARTED","at":"2040-05-01T10:00:00Z",
                        "starts_at":"2040-05-01T10:00:00Z","ends_at":"2040-05-01T11:00:00Z","seconds_per_minute":9.0}]})
                } else {
                    json!({"events":[]})
                }
            } else if path.ends_with("/cases") {
                calls.opened.fetch_add(1, Ordering::SeqCst);
                json!({"case_id":"late-case"})
            } else if path.ends_with("/actions") {
                let number = calls.actions.fetch_add(1, Ordering::SeqCst);
                json!({"action_id":format!("late-action-{number}"),"ready_at":"2040-05-01T11:00:00Z"})
            } else if path.ends_with("/close") {
                calls.closed.fetch_add(1, Ordering::SeqCst);
                json!({"case_id":"late-case","outcome":"REJECTED"})
            } else {
                calls.reads.fetch_add(1, Ordering::SeqCst);
                json!({"run_id":id,"status":if ended {"ENDED"} else {"RUNNING"},"at":at,
                    "ends_at":"2040-05-01T11:00:00Z","messages":[],"cases":[]})
            };
            (axum::http::StatusCode::OK, Json(response))
        }
    });
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let fixture_url = format!("http://{}", socket.local_addr().unwrap());
    let fixture_server = tokio::spawn(async move { axum::serve(socket, fixture).await.unwrap() });
    sqlx::query("INSERT INTO hydration_activation(singleton,city_url,city_instance,digest,ready) VALUES(true,$1,$2,repeat('0',64),true)")
        .bind(&fixture_url).bind("late-clock").execute(&pool).await.unwrap();
    let probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = probe.local_addr().unwrap().port();
    drop(probe);
    let start = || {
        Process(
            Command::new(env!("CARGO_BIN_EXE_golden-hour"))
                .env(
                    "DATABASE_URL",
                    pool.connect_options().to_url_lossy().as_str(),
                )
                .env("CITY_URL", &fixture_url)
                .env("CITY_KEY", "synthetic-local-only")
                .env("CITY_INSTANCE", "late-clock")
                .env("PORT", port.to_string())
                .env_remove("OPENAI_API_KEY")
                .spawn()
                .unwrap(),
        )
    };
    let client = reqwest::Client::new();
    let send = |id: &'static str, n: i64| {
        client
            .post(format!("http://127.0.0.1:{port}/events"))
            .bearer_auth("synthetic-local-only")
            .json(&json!({"run_id":id,"n":n,"kind":"MESSAGE",
            "id":format!("{id}-{n}"),"bank":"DOEL","at":"2040-05-01T10:01:00Z","transfer_ref":null,
            "customer":{"id":"late-caller","name":"Synthetic caller","accounts":[]},
            "text":"Please check a transfer.","attachments":[]}))
            .send()
    };
    let process = start();
    within(|| async {
        send("late-one", 2)
            .await
            .is_ok_and(|res| res.status().is_success())
    })
    .await;
    assert!(send("late-two", 2).await.unwrap().status().is_success());
    within(|| async {
        activity
            .iter()
            .all(|run| run.closed.load(Ordering::SeqCst) == 1)
    })
    .await;
    assert_eq!(activity[0].actions.load(Ordering::SeqCst), 0);
    assert!(activity[1].actions.load(Ordering::SeqCst) > 0);
    assert!(
        activity
            .iter()
            .all(|run| run.reads.load(Ordering::SeqCst) == 1)
    );
    drop(process);

    stopped.store(true, Ordering::SeqCst);
    let process = start();
    within(|| async {
        send("late-two", 3)
            .await
            .is_ok_and(|res| res.status().is_success())
    })
    .await;
    within(|| async {
        sqlx::query_scalar::<_,bool>("SELECT COALESCE(bool_and(e.processed_at IS NOT NULL),false)
            FROM city_events e JOIN city_runs r ON r.id=e.run_id WHERE r.external_run_id='late-two' AND e.n=3")
            .fetch_one(&pool).await.unwrap()
    }).await;
    assert_eq!(activity[1].opened.load(Ordering::SeqCst), 1);
    assert!(activity[1].reads.load(Ordering::SeqCst) >= 2);
    drop(process);
    fixture_server.abort();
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
