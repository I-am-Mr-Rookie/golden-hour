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
    sqlx::query("UPDATE engine_cases SET state=jsonb_set(jsonb_set(state,'{record,money}',$1),'{assessments}',$2)")
        .bind(money)
        .bind(json!([{"bank":"BCB","account":"BC-synthetic","key":"fixture-assessed","tier":"INVOLVED","model_involved":false}]))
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
        let mut request = json!({"type":kind,"account_id":"BC-synthetic","amount":amount,"basis":"synthetic-policy",
            "retained":11,"freeze_id":"fixture-freeze","evidence":[evidence],"checked_at":"2040-05-01T10:00:00Z"});
        if kind != "RELEASE_FREEZE" {
            request["assessment"] = json!("fixture-assessed");
        }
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FraudCase {
    FastOutflow,
    VagueBanglish,
    OrdinaryShop,
    PriorFriend,
    CallerSimSwap,
    Statement,
    ExpiredWatch,
}

#[ignore = "requires disposable PostgreSQL"]
#[sqlx::test(migrations = "./migrations")]
async fn verified_fast_outflow_freezes_only_retained_funds(pool: PgPool) {
    fraud_fixture(pool, FraudCase::FastOutflow, "SUSPECTED", Some(30)).await;
}

#[ignore = "requires disposable PostgreSQL"]
#[sqlx::test(migrations = "./migrations")]
async fn vague_banglish_traces_without_reader_intent_or_stated_amount(pool: PgPool) {
    fraud_fixture(pool, FraudCase::VagueBanglish, "SUSPECTED", Some(100)).await;
}

#[ignore = "requires disposable PostgreSQL"]
#[sqlx::test(migrations = "./migrations")]
async fn report_against_ordinary_shop_does_not_freeze(pool: PgPool) {
    fraud_fixture(pool, FraudCase::OrdinaryShop, "UNCERTAIN", None).await;
}

#[ignore = "requires disposable PostgreSQL"]
#[sqlx::test(migrations = "./migrations")]
async fn report_against_prior_friend_does_not_freeze(pool: PgPool) {
    fraud_fixture(pool, FraudCase::PriorFriend, "HONEST", None).await;
}

#[ignore = "requires disposable PostgreSQL"]
#[sqlx::test(migrations = "./migrations")]
async fn recent_caller_sim_change_supports_temporary_freeze(pool: PgPool) {
    fraud_fixture(pool, FraudCase::CallerSimSwap, "SUSPECTED", Some(100)).await;
}

#[ignore = "requires disposable PostgreSQL"]
#[sqlx::test(migrations = "./migrations")]
async fn accepted_statement_reuses_matching_model_verdict_at_permanent_only_bank(pool: PgPool) {
    fraud_fixture(pool, FraudCase::Statement, "SUSPECTED", Some(100)).await;
}

#[ignore = "requires disposable PostgreSQL"]
#[sqlx::test(migrations = "./migrations")]
async fn expired_watch_on_empty_account_is_consumed_once(pool: PgPool) {
    fraud_fixture(pool, FraudCase::ExpiredWatch, "UNCERTAIN", None).await;
}

async fn fraud_fixture(pool: PgPool, scenario: FraudCase, tier: &str, expected: Option<i64>) {
    const ROOT: &str = "TX-sandbox-origin";
    const TRANSFER_AT: &str = "2041-05-01T10:00:00Z";
    const OUT_AT: &str = "2041-05-01T10:02:00Z";
    const CITY_NOW: &str = "2041-05-01T10:04:00Z";
    let posted = Arc::new(std::sync::Mutex::new(Vec::<Value>::new()));
    let cleared = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let captures = (posted.clone(), cleared.clone());
    let fixture = Router::new().fallback(move |request: Request| {
        let (posted, cleared) = captures.clone();
        async move {
            let prior_discovered = cleared.load(Ordering::SeqCst);
            let hold = json!({"freeze_id":"sandbox-hold","account_id":"BC-target","amount":30,
                "kind":"TEMPORARY","status":"ACTIVE","basis":"synthetic-fraud-policy"});
            let cash = if scenario == FraudCase::ExpiredWatch { 100 } else { 70 };
            let path = request.uri().path().to_owned();
            let (status, body) = if path.ends_with("/cases") {
                (200, json!({"case_id":"sandbox-case"}))
            } else if path.ends_with("/actions") {
                let bytes = axum::body::to_bytes(request.into_body(), 5000).await.unwrap();
                let body: Value = serde_json::from_slice(&bytes).unwrap();
                let mut posted = posted.lock().unwrap();
                let n = posted.len();
                posted.push(body);
                (200, json!({"action_id":format!("sandbox-act-{n}"),"ready_at":"2041-05-01T10:55:00Z"}))
            } else if path.ends_with("/inbox") {
                (200, json!({"events":[]}))
            } else if path.ends_with(&format!("/transfers/{ROOT}")) {
                (200, json!({"ref":ROOT,"at":TRANSFER_AT,"amount":100,"memo":"",
                    "from_account":"DW-source","from_bank":"DOEL","to_account":"BC-target","to_bank":"BCB"}))
            } else if path.ends_with("/transfers/TX-sandbox-cash") {
                (200,                     json!({"ref":"TX-sandbox-cash","at":OUT_AT,"amount":cash,"memo":"",
                    "from_account":"BC-target","from_bank":"BCB","to_account":"CASH","to_bank":"CASH"}))
            } else if path.ends_with("/accounts/BC-target/transfers") {
                let prior = scenario == FraudCase::PriorFriend || prior_discovered;
                let mut history = vec![json!({"ref":ROOT,"at":TRANSFER_AT,"dir":"IN","amount":100,
                    "other_bank":"DOEL","other":"DW-source","dealt_before":prior})];
                if prior {
                    history.push(json!({"ref":"TX-sandbox-old","at":"2041-04-27T08:00:00Z","dir":"OUT",
                        "amount":17,"other_bank":"DOEL","other":"DW-source"}));
                }
                if matches!(scenario, FraudCase::FastOutflow | FraudCase::ExpiredWatch) {
                    history.push(
                        json!({"ref":"TX-sandbox-cash","at":OUT_AT,"dir":"OUT","amount":cash,
                        "other_bank":"CASH","other":"CASH"}));
                }
                (200, json!({"account_id":"BC-target","transfers":history}))
            } else if path.ends_with("/accounts/DW-source/transfers") {
                (200, json!({"account_id":"DW-source","transfers":[]}))
            } else if path.ends_with("/accounts/DW-source") {
                (200, json!({"account_id":"DW-source","bank":"DOEL","type":"PERSONAL","opened":"2038-01-01",
                    "view":"FULL","customer_id":"sandbox-caller","owner":"Synthetic","phone":"","balance":100,"monthly":[],"freezes":[],
                    "sim_changed":(scenario == FraudCase::CallerSimSwap).then_some("2041-05-01T09:00:00Z")}))
            } else if path.ends_with("/accounts/BC-target") {
                (200, json!({"account_id":"BC-target","bank":"BCB",
                    "type":if scenario == FraudCase::OrdinaryShop {"MERCHANT"} else {"PERSONAL"},
                    "opened":if matches!(scenario,FraudCase::VagueBanglish|FraudCase::Statement) {"2041-04-30"} else {"2038-01-01"},
                        "view":"FULL","customer_id":"sandbox-recipient","owner":"Synthetic","phone":"","balance":200,"monthly":[],
                        "freezes":if prior_discovered { vec![hold] } else { vec![] }}),)
            } else if path.ends_with("/freezes/sandbox-hold") {
                (200, hold)
            } else if path.ends_with("/sandbox-run") {
                (200, json!({"run_id":"sandbox-run","status":"RUNNING","at":CITY_NOW,
                    "ends_at":"2041-05-01T11:00:00Z","messages":[],"cases":[]}))
            } else {
                (404, json!({"code":"NOT_FOUND"}))
            };
            (axum::http::StatusCode::from_u16(status).unwrap(), Json(body))
        }
    });
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", socket.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(socket, fixture).await.unwrap() });
    sqlx::query("INSERT INTO hydration_activation(singleton,city_url,city_instance,digest,ready) VALUES(true,$1,$2,repeat('0',64),true)")
        .bind(&url).bind("fraud-sandbox").execute(&pool).await.unwrap();
    let rule = if scenario == FraudCase::Statement {
        json!({"permanent":{"quote":"Trace and statement required.","rule":{"evidence":["TRACE","STATEMENT"],
            "additional":[],"split":"ONE_PER_CASE_ACCOUNT"}}})
    } else {
        json!({"temporary":{"quote":"Trace required for a 20 minute hold.","rule":{"evidence":["TRACE"],"additional":[],
            "split":"ONE_PER_CASE_ACCOUNT","minutes":20}}})
    };
    let mut card = json!({"meta":{"id":"synthetic-fraud-policy","issuer":"BCB","title":"Synthetic policy","issued":"2040-01-01","effective":"2040-01-01"},
        "extraction":rule});
    card["extraction"]["kind"] = json!("MANUAL");
    if scenario == FraudCase::FastOutflow {
        card["extraction"]["release"] = json!({"quote":"Release requires the account check.",
            "rule":{"evidence":["ACCOUNT_CHECK"],"conditions":[]}});
    }
    sqlx::query("INSERT INTO rule_cards(scope,source_hash,issuer,document_id,card,cache_version) VALUES('',sha256('fraud'::bytea),'BCB','synthetic-fraud-policy',$1,1)")
        .bind(card).execute(&pool).await.unwrap();

    let probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = probe.local_addr().unwrap().port();
    drop(probe);
    let process = Process(
        Command::new(env!("CARGO_BIN_EXE_golden-hour"))
            .env(
                "DATABASE_URL",
                pool.connect_options().to_url_lossy().as_str(),
            )
            .env("CITY_URL", &url)
            .env("CITY_KEY", "synthetic-local-only")
            .env("CITY_INSTANCE", "fraud-sandbox")
            .env("PORT", port.to_string())
            .env_remove("OPENAI_API_KEY")
            .env_remove("META_API_KEY")
            .spawn()
            .unwrap(),
    );
    let client = reqwest::Client::new();
    let send = |body: Value| {
        client
            .post(format!("http://127.0.0.1:{port}/events"))
            .bearer_auth("synthetic-local-only")
            .json(&body)
            .send()
    };
    within(|| async { send(json!({"run_id":"sandbox-run","n":1,"kind":"RUN_STARTED","at":"2041-05-01T10:00:00Z",
        "starts_at":"2041-05-01T10:00:00Z","ends_at":"2041-05-01T11:00:00Z","seconds_per_minute":9}))
        .await.is_ok_and(|result|result.status().is_success()) }).await;
    let text = if scenario == FraudCase::VagueBanglish {
        "Bhai amar taka nai, ki hoilo?"
    } else {
        "The transfer was not authorized."
    };
    assert!(send(json!({"run_id":"sandbox-run","n":2,"kind":"MESSAGE","at":CITY_NOW,"id":"sandbox-message",
        "bank":"DOEL","customer":{"id":"sandbox-caller","name":"Synthetic","accounts":["DW-source"]},
        "text":text,"attachments":[],"transfer_ref":ROOT})).await.unwrap().status().is_success());
    let assessment = || {
        sqlx::query_scalar::<_, Option<String>>("SELECT a->>'tier' FROM engine_cases
        CROSS JOIN LATERAL jsonb_array_elements(state->'assessments') a WHERE a->>'account'='BC-target' AND NOT dirty").fetch_optional(&pool)
    };
    within(|| async { assessment().await.unwrap().flatten().as_deref() == Some(tier) }).await;
    let key = || {
        sqlx::query_scalar::<_, String>(
            "SELECT a->>'key' FROM engine_cases CROSS JOIN LATERAL
        jsonb_array_elements(state->'assessments') a WHERE a->>'account'='BC-target'",
        )
        .fetch_one(&pool)
    };
    let before = key().await.unwrap();
    if scenario == FraudCase::Statement {
        assert!(
            !posted
                .lock()
                .unwrap()
                .iter()
                .any(|action| action["type"] == "REQUEST_FREEZE")
        );
        // Persist a successful judge result, exactly where a validated model response lands.
        // No model transport or provider credentials are used by this fixture.
        sqlx::query("UPDATE engine_cases SET state=jsonb_set(state,'{assessments,0,model_involved}','true') WHERE state->'assessments'->0->>'key'=$1")
            .bind(&before).execute(&pool).await.unwrap();
        assert!(
            send(
                json!({"run_id":"sandbox-run","n":3,"kind":"CALLER_UPDATE","at":CITY_NOW,
            "message_id":"sandbox-message","info":"HOW_IT_HAPPENED","evidence_id":"ST-sandbox",
            "text":"","attachments":[]})
            )
            .await
            .unwrap()
            .status()
            .is_success()
        );
    }
    if scenario == FraudCase::FastOutflow {
        assert!(
            send(
                json!({"run_id":"sandbox-run","n":3,"kind":"CALLER_UPDATE","at":CITY_NOW,
            "message_id":"sandbox-message","info":"HOW_IT_HAPPENED","evidence_id":"ST-sandbox",
            "text":"The card was locked before I called.","attachments":[]})
            )
            .await
            .unwrap()
            .status()
            .is_success()
        );
        within(|| async { key().await.is_ok_and(|key| key != before) }).await;
    }
    if let Some(expected) = expected {
        let result = tokio::time::timeout(Duration::from_secs(8), async {
            loop {
                if posted.lock().unwrap().iter().any(|action| {
                    action["type"] == "REQUEST_FREEZE"
                        && action["account_id"] == "BC-target"
                        && action["amount"] == expected
                }) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await;
        if result.is_err() {
            let case: Value = sqlx::query_scalar("SELECT state FROM engine_cases")
                .fetch_one(&pool)
                .await
                .unwrap();
            let asks: Vec<Value> =
                sqlx::query_scalar("SELECT request FROM engine_actions ORDER BY id")
                    .fetch_all(&pool)
                    .await
                    .unwrap();
            panic!(
                "{scenario:?}: expected {expected} held; assessments={}; accepted_evidence={}; steps={}; actions={asks:?}; posted={:?}",
                case["assessments"],
                case["evidence"],
                case["record"]["steps"],
                posted.lock().unwrap()
            );
        }
    } else {
        let guarded: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM engine_actions WHERE request->>'type'='REQUEST_FREEZE'",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(guarded, 0);
        assert!(
            !posted
                .lock()
                .unwrap()
                .iter()
                .any(|action| action["type"] == "REQUEST_FREEZE")
        );
    }
    if scenario == FraudCase::FastOutflow {
        let action_id = || {
            sqlx::query_scalar::<_, String>("SELECT city_action FROM engine_actions WHERE request->>'type'='REQUEST_FREEZE' AND state='pending'")
            .fetch_optional(&pool)
        };
        within(|| async { action_id().await.unwrap().is_some() }).await;
        let freeze_action = action_id().await.unwrap().unwrap();
        cleared.store(true, Ordering::SeqCst);
        assert!(send(json!({"run_id":"sandbox-run","n":4,"kind":"ACTION_RESULT","at":CITY_NOW,"action_id":freeze_action,
            "result":{"status":"ACCEPTED","freeze_id":"sandbox-hold","kind":"TEMPORARY"}})).await.unwrap().status().is_success());
        within(|| async {
            posted.lock().unwrap().iter().any(|action| {
                action["type"] == "RELEASE_FREEZE" && action["freeze_id"] == "sandbox-hold"
            })
        })
        .await;
        let action_id = || {
            sqlx::query_scalar::<_,String>("SELECT city_action FROM engine_actions WHERE request->>'type'='RELEASE_FREEZE' AND state='pending'")
            .fetch_optional(&pool)
        };
        within(|| async { action_id().await.unwrap().is_some() }).await;
        let release_action = action_id().await.unwrap().unwrap();
        assert!(send(json!({"run_id":"sandbox-run","n":5,"kind":"ACTION_RESULT","at":CITY_NOW,"action_id":release_action,
            "result":{"status":"ACCEPTED"}})).await.unwrap().status().is_success());
        within(|| async {
            sqlx::query_scalar::<_, bool>(
                "SELECT record->'freezes'->0->>'status'='RELEASED' FROM case_records",
            )
            .fetch_one(&pool)
            .await
            .unwrap()
        })
        .await;
    }
    if scenario == FraudCase::ExpiredWatch {
        sqlx::query("INSERT INTO engine_actions(case_id,purpose,bank,request,state,summary)
            SELECT id,'expired-fixture','BCB','{\"type\":\"WATCH_ACCOUNT\",\"account_id\":\"BC-target\"}','done',
            '{\"ends_at\":\"2041-05-01T10:03:00Z\"}' FROM engine_cases").execute(&pool).await.unwrap();
        within(|| async {
            sqlx::query_scalar::<_, bool>(
                "SELECT summary->>'expiry_checked'='true'
            FROM engine_actions WHERE purpose='expired-fixture'",
            )
            .fetch_one(&pool)
            .await
            .unwrap_or(false)
        })
        .await;
        assert_eq!(
            sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM engine_actions WHERE request->>'type'='WATCH_ACCOUNT'"
            )
            .fetch_one(&pool)
            .await
            .unwrap(),
            1
        );
    }
    if scenario == FraudCase::Statement {
        assert_eq!(key().await.unwrap(), before);
        assert!(posted.lock().unwrap().iter().any(|action| {
            action["type"] == "REQUEST_FREEZE"
                && action["evidence"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|id| id == "ST-sandbox")
        }));
    }
    drop(process);
    server.abort();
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
