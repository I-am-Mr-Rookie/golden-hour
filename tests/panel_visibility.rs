use axum::{Json, Router, extract::Request};
use serde_json::{Value, json};
use sqlx::{ConnectOptions, PgPool};
use std::{
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

#[ignore = "requires disposable PostgreSQL"]
#[sqlx::test(migrations = "./migrations")]
async fn panel_closing_replies(pool: PgPool) {
    let fixture = Router::new().fallback(|request: Request| async move {
        let path = request.uri().path().to_owned();
        let response = if path.ends_with("/inbox") {
            json!({"events":[]})
        } else if path.ends_with("/close") {
            let case = path.split('/').rev().nth(1).unwrap();
            let body = axum::body::to_bytes(request.into_body(), 4096)
                .await
                .unwrap();
            let request: Value = serde_json::from_slice(&body).unwrap();
            json!({"case_id":case,"outcome":request["outcome"]})
        } else {
            json!({"run_id":"closing","status":"RUNNING","at":"2040-05-01T10:59:00Z",
                "ends_at":"2040-05-01T11:00:00Z","messages":[],"cases":[]})
        };
        Json(response)
    });
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let fixture_url = format!("http://{}", socket.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(socket, fixture).await.unwrap() });
    let run_id: i64 = sqlx::query_scalar(
        "INSERT INTO city_runs(city_url,city_instance,external_run_id,replay_cursor)
         VALUES($1,'synthetic-engine','closing',1) RETURNING id",
    )
    .bind(&fixture_url)
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO city_events(run_id,n,kind,payload,processed_at)
                 VALUES($1,1,'RUN_STARTED',$2,clock_timestamp())",
    )
    .bind(run_id)
    .bind(
        json!({"starts_at":"2040-05-01T10:00:00Z","ends_at":"2040-05-01T11:00:00Z",
            "seconds_per_minute":30.0,"at":"2040-05-01T10:00:00Z"}),
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO hydration_activation(singleton,city_url,city_instance,digest,ready)
                 VALUES(true,$1,'synthetic-engine',repeat('0',64),true)",
    )
    .bind(&fixture_url)
    .execute(&pool)
    .await
    .unwrap();

    let outcomes = [("LOST", 0), ("PARTIAL", 40), ("RECOVERED", 100)];
    let mut opened_n = 1;
    for language in ["en", "bn", "banglish"] {
        for (outcome, frozen) in outcomes.into_iter().chain([("REJECTED", 0)]) {
            opened_n += 1;
            let case = format!("{language}-{outcome}");
            let root = (outcome != "REJECTED").then(|| format!("TX-{case}"));
            sqlx::query("INSERT INTO engine_cases(id,run_id,city_case,root_ref,state)
                         VALUES($1,$2,$1,$3,$4)")
                .bind(&case)
                .bind(run_id)
                .bind(&root)
                .bind(json!({"id":case,"city_case":case,"opened_n":opened_n,"bank":"DOEL",
                    "customer":"synthetic-caller","message":case,"language":language,"intent":"theft",
                    "source_accounts":[],"root":root,"receiver":"BC-secret-account",
                    "evidence":[],"closed":false,"record":{"stolen":100,"frozen":frozen,"steps":[]}}))
                .execute(&pool)
                .await
                .unwrap();
        }
    }
    let port_probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = port_probe.local_addr().unwrap().port();
    drop(port_probe);
    let _process = Process(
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
    );
    within(|| async {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM engine_cases WHERE closed")
            .fetch_one(&pool)
            .await
            .unwrap()
            == 12
    })
    .await;
    server.abort();

    for (language, lost, partial, recovered, receipt) in [
        (
            "en",
            "No permanent freeze",
            "Part of",
            "full traced amount",
            "We received your message. To follow up, contact your bank through its official support channel.",
        ),
        (
            "bn",
            "স্থায়ীভাবে আটকে",
            "কিছু অংশ",
            "পুরো টাকা",
            "আপনার বার্তা পেয়েছি। পরবর্তী পদক্ষেপের জন্য আপনার ব্যাংকের অফিসিয়াল সহায়তা চ্যানেলে যোগাযোগ করুন।",
        ),
        (
            "banglish",
            "freeze kora jayni",
            "kichu ongsho",
            "puro taka",
            "Apnar message peyechi. Porer dhaper jonno apnar banker official support-e jogajog korun.",
        ),
    ] {
        for (outcome, text) in [
            ("LOST", lost),
            ("PARTIAL", partial),
            ("RECOVERED", recovered),
            ("REJECTED", receipt),
        ] {
            let body: Value =
                sqlx::query_scalar("SELECT request FROM engine_closures WHERE case_id=$1")
                    .bind(format!("{language}-{outcome}"))
                    .fetch_one(&pool)
                    .await
                    .unwrap();
            assert_eq!(body["outcome"], outcome);
            let reply = body["reply"].as_str().unwrap();
            assert!(reply.contains(text), "{language} {outcome}: {reply}");
            assert!(!reply.contains("BC-secret-account") && !reply.contains("refunded"));
            if outcome == "REJECTED" {
                assert_eq!(reply, receipt);
            } else if language == "en" && outcome != "LOST" {
                assert!(reply.contains("frozen"), "{reply}");
            }
        }
    }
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

#[ignore = "requires disposable PostgreSQL"]
#[sqlx::test(migrations = "./migrations")]
async fn panel_receiver_bank_down(pool: PgPool) {
    // Astra's FastOutflow fixture, with the unrelated scenarios removed.
    const ROOT: &str = "TX-sandbox-origin";
    const TRANSFER_AT: &str = "2041-05-01T10:00:00Z";
    const OUT_AT: &str = "2041-05-01T10:02:00Z";
    const CITY_NOW: &str = "2041-05-01T10:04:00Z";
    let recovered = Arc::new(AtomicBool::new(false));
    let lookup = Arc::new(AtomicUsize::new(0));
    let captures = (recovered.clone(), lookup.clone());
    let fixture = Router::new().fallback(move |request: Request| {
        let (recovered, lookup) = captures.clone();
        async move {
            let path = request.uri().path();
            let (status, body) = if path.ends_with("/cases") {
                (200, json!({"case_id":"sandbox-case-0"}))
            } else if path.ends_with("/actions") {
                (200, json!({"action_id":"sandbox-action","ready_at":"2041-05-01T10:55:00Z"}))
            } else if path.ends_with("/inbox") {
                (200, json!({"events":[]}))
            } else if path.ends_with(&format!("/transfers/{ROOT}")) {
                (200, json!({"ref":ROOT,"at":TRANSFER_AT,"amount":100,"memo":"",
                    "from_account":"DW-source","from_bank":"DOEL","to_account":"BC-target","to_bank":"BCB"}))
            } else if path.ends_with("/accounts/BC-target/transfers") {
                (200, json!({"account_id":"BC-target","transfers":[
                    {"ref":ROOT,"at":TRANSFER_AT,"dir":"IN","amount":100,"other_bank":"DOEL","other":"DW-source","dealt_before":false},
                    {"ref":"TX-sandbox-cash","at":OUT_AT,"dir":"OUT","amount":70,"other_bank":"CASH","other":"CASH"}
                ]}))
            } else if path.ends_with("/accounts/DW-source/transfers") {
                (200, json!({"account_id":"DW-source","transfers":[]}))
            } else if path.ends_with("/accounts/DW-source") {
                (200, json!({"account_id":"DW-source","bank":"DOEL","type":"PERSONAL","opened":"2038-01-01",
                    "view":"FULL","customer_id":"sandbox-caller","owner":"Synthetic","phone":"","balance":100,"monthly":[],"freezes":[]}))
            } else if path.ends_with("/accounts/BC-target") {
                lookup.fetch_add(1, Ordering::SeqCst);
                if recovered.load(Ordering::SeqCst) {
                    (200, json!({"account_id":"BC-target","bank":"BCB","type":"PERSONAL","opened":"2038-01-01",
                        "view":"FULL","customer_id":"sandbox-recipient","owner":"Synthetic","phone":"","balance":200,"monthly":[],"freezes":[]}))
                } else {
                    (503, json!({"error":"BANK_UNAVAILABLE"}))
                }
            } else if path.ends_with("/sandbox-run") {
                (200, json!({"run_id":"sandbox-run","status":"RUNNING","at":if recovered.load(Ordering::SeqCst) {
                    "2041-05-01T10:05:05Z"
                } else { CITY_NOW }, "ends_at":"2041-05-01T11:00:00Z","messages":[],"cases":[]}))
            } else {
                (404, json!({"error":"NOT_FOUND"}))
            };
            (axum::http::StatusCode::from_u16(status).unwrap(), Json(body))
        }
    });
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", socket.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(socket, fixture).await.unwrap() });
    sqlx::query(
        "INSERT INTO hydration_activation(singleton,city_url,city_instance,digest,ready)
                 VALUES(true,$1,'fraud-sandbox',repeat('0',64),true)",
    )
    .bind(&url)
    .execute(&pool)
    .await
    .unwrap();

    let probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = probe.local_addr().unwrap().port();
    drop(probe);
    let _process = Process(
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
    within(|| async {
        send(
            json!({"run_id":"sandbox-run","n":1,"kind":"RUN_STARTED","at":TRANSFER_AT,
            "starts_at":TRANSFER_AT,"ends_at":"2041-05-01T11:00:00Z","seconds_per_minute":60}),
        )
        .await
        .is_ok_and(|result| result.status().is_success())
    })
    .await;
    assert!(send(json!({"run_id":"sandbox-run","n":2,"kind":"MESSAGE","at":CITY_NOW,"id":"sandbox-message",
        "bank":"DOEL","customer":{"id":"sandbox-caller","name":"Synthetic","accounts":["DW-source"]},
        "text":"The transfer was not authorized.","attachments":[],"transfer_ref":ROOT}))
        .await.unwrap().status().is_success());
    within(|| async {
        lookup.load(Ordering::SeqCst) > 0
            && sqlx::query_scalar::<_, bool>("SELECT NOT dirty FROM engine_cases")
                .fetch_one(&pool)
                .await
                .unwrap_or(false)
    })
    .await;
    let state: Value = sqlx::query_scalar("SELECT state FROM engine_cases")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(state["record"]["unsure"], true);
    assert_eq!(state["assessments"], json!([]));
    let step = state["record"]["steps"]
        .as_array()
        .unwrap()
        .iter()
        .find(|step| step["key"] == "lookup:account:BC-target")
        .unwrap();
    assert_eq!(step["result"], "HELD");
    let retry =
        chrono::DateTime::parse_from_rfc3339(state["next_judge_review"].as_str().unwrap()).unwrap();
    let attempt = chrono::DateTime::parse_from_rfc3339(step["at"].as_str().unwrap()).unwrap();
    assert_eq!(retry - attempt, chrono::TimeDelta::minutes(1));

    recovered.store(true, Ordering::SeqCst);
    within(|| async {
        sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM engine_cases,
            jsonb_array_elements(state->'assessments') a WHERE a->>'account'='BC-target')",
        )
        .fetch_one(&pool)
        .await
        .unwrap()
    })
    .await;
    let events: i64 = sqlx::query_scalar("SELECT count(*) FROM city_events")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(events, 2);
    server.abort();
}

#[ignore = "requires disposable PostgreSQL"]
#[sqlx::test(migrations = "./migrations")]
async fn panel_history_121(pool: PgPool) {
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
                if body["type"] != "ASK_CALLER" {
                    assert_eq!(body["evidence"], json!(["ST-fixture","TX-synthetic"]));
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
            "permanent":{"quote":"Trace required; split requests allowed.","rule":{"evidence":["TRACE"],"additional":[],"split":"ALLOWED"}},
            "temporary":{"quote":"Trace required; temporary holds last 20 minutes.","rule":{"evidence":["TRACE"],"additional":[],"split":"ALLOWED","minutes":20,"renewable":false}},
            "confirm":{"quote":"Trace and statement required.","rule":{"evidence":["TRACE","STATEMENT"],"additional":[],"before_expiry":false}},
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
    let mut tx = lock_run(&pool).await;

    let steps = (1..=121).map(|i| json!({"key":format!("step:{i}"), "kind":"READ", "n":i, "bank":"DOEL", "cost_usd":0.01})).collect::<Vec<_>>();
    sqlx::query("UPDATE engine_cases SET state=jsonb_set(state,'{record,steps}',$1),dirty=true")
        .bind(json!(steps))
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    tokio::time::sleep(Duration::from_secs(1)).await;
    let counts:(i32,i32,String)=sqlx::query_as("SELECT jsonb_array_length(e.state->'record'->'steps'),jsonb_array_length(c.record->'steps'),c.record->'steps'->0->>'n' FROM case_records c JOIN engine_cases e USING(id)").fetch_one(&pool).await.unwrap();
    println!(
        "history-probe saved={} visible={} first_n={}",
        counts.0, counts.1, counts.2
    );
    assert_eq!(counts, (121, 121, "1".into()));

    let mut tx = lock_run(&pool).await;
    let money = json!([{"ref":"TX-synthetic","from":"BC-origin","to":"BC-synthetic","from_bank":"BCB","to_bank":"BCB"}]);
    sqlx::query("UPDATE engine_cases SET state=jsonb_set(jsonb_set(jsonb_set(state,'{record,money}',$1),'{assessments}',$2),'{record,freezes}',$3)")
        .bind(money)
        .bind(json!([{"bank":"BCB","account":"BC-synthetic","key":"fixture-assessed","tier":"INVOLVED","model_involved":false,"model_checked":true,"independent_signals":2}]))
        .bind(json!([{"id":"fixture-freeze","account":"BC-synthetic","bank":"BCB","amount":4,"kind":"TEMPORARY",
            "status":"ACTIVE","basis":"synthetic-policy","at":"2040-05-01T10:00:00Z","rule_minutes":20}]))
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("UPDATE engine_cases SET state=jsonb_set(jsonb_set(state,'{record,banks}',$2),'{evidence}',$1)")
        .bind(json!([{"message":"fixture-message","info":"HOW_IT_HAPPENED","id":"ST-fixture","files":[]}]))
        .bind(json!(["DOEL","BCB"]))
        .execute(&mut *tx)
        .await.unwrap();
    for (purpose, kind, amount) in [
        ("eligible", "REQUEST_FREEZE", 7),
        ("confirmation", "CONFIRM_FREEZE", 4),
    ] {
        let request = json!({"type":kind,"account_id":"BC-synthetic","amount":amount,"basis":"synthetic-policy",
            "retained":11,"freeze_id":"fixture-freeze","evidence":["ST-fixture","TX-synthetic"],
            "checked_at":"2040-05-01T10:00:00Z","assessment":"fixture-assessed"});
        sqlx::query("INSERT INTO engine_actions(case_id,purpose,bank,request) SELECT id,$1,'BCB',$2 FROM engine_cases")
            .bind(purpose).bind(request).execute(&mut *tx).await.unwrap();
    }
    tx.commit().await.unwrap();
    within(|| async {
        sqlx::query_scalar::<_,i64>("SELECT count(*) FROM engine_actions WHERE purpose IN ('eligible','confirmation') AND state='pending'")
            .fetch_one(&pool).await.unwrap() == 2
    }).await;

    for (n, purpose, kind, freeze_id) in [
        (3, "eligible", "TEMPORARY", "fixture-freeze-new"),
        (4, "confirmation", "PERMANENT", "fixture-freeze"),
    ] {
        let action: String =
            sqlx::query_scalar("SELECT city_action FROM engine_actions WHERE purpose=$1")
                .bind(purpose)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert!(
            send(json!({"run_id":"fixture-run","n":n,"kind":"ACTION_RESULT",
            "at":"2040-05-01T10:02:00Z","action_id":action,
            "result":{"status":"ACCEPTED","freeze_id":freeze_id,"kind":kind}}))
            .await
            .unwrap()
            .status()
            .is_success()
        );
    }
    within(|| async {
        sqlx::query_scalar::<_,i64>("SELECT count(*) FROM engine_actions WHERE purpose IN ('eligible','confirmation') AND state='done'")
            .fetch_one(&pool).await.unwrap() == 2
    }).await;

    let case_id: String = sqlx::query_scalar("SELECT id FROM case_records")
        .fetch_one(&pool)
        .await
        .unwrap();
    for (role, bank, digit) in [("admin", None, "a"), ("bank", Some("BCB"), "b")] {
        let token = digit.repeat(64);
        sqlx::query(
            "WITH u AS (
              INSERT INTO portal_users(email,password_hash,role,bank,status)
              VALUES($1,'fixture',$2,$3,'approved') RETURNING id)
            INSERT INTO portal_sessions(token_hash,user_id,expires_at)
            SELECT sha256(convert_to($4,'UTF8')),id,now()+interval '1 hour' FROM u",
        )
        .bind(format!("{role}@example.invalid"))
        .bind(role)
        .bind(bank)
        .bind(&token)
        .execute(&pool)
        .await
        .unwrap();
        let detail: Value = client
            .get(format!("http://127.0.0.1:{port}/api/cases/{case_id}"))
            .header("Cookie", format!("__Host-gh_session={token}"))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        let steps: Vec<_> = detail["steps"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|step| {
                matches!(
                    step["kind"].as_str(),
                    Some("REQUEST_FREEZE" | "CONFIRM_FREEZE")
                )
            })
            .collect();
        assert_eq!(steps.len(), 4, "{steps:?}");
        for step in steps {
            assert_eq!(
                step["evidence"],
                if role == "admin" {
                    json!(["ST-fixture", "TX-synthetic"])
                } else {
                    json!([])
                }
            );
        }
        assert!(
            detail["steps"]
                .as_array()
                .unwrap()
                .iter()
                .all(|step| step.get("action_evidence").is_none())
        );
    }
    drop(process);
    server.abort();
}

async fn lock_run(pool: &PgPool) -> sqlx::Transaction<'_, sqlx::Postgres> {
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock(-id) FROM city_runs")
        .execute(&mut *tx)
        .await
        .unwrap();
    tx
}

#[ignore = "requires disposable PostgreSQL"]
#[sqlx::test(migrations = "./migrations")]
async fn panel_student_fee_verdict(pool: PgPool) {
    let (verdicts, releases) = student_fee_fixture(&pool, false).await;
    assert_eq!(verdicts, ["INVOLVED", "HONEST"]);
    assert_eq!(releases, 1);
}

#[ignore = "requires disposable PostgreSQL"]
#[sqlx::test(migrations = "./migrations")]
async fn panel_missing_recipient_statement(pool: PgPool) {
    let (verdicts, releases) = student_fee_fixture(&pool, true).await;
    assert_eq!(verdicts, ["INVOLVED", "HONEST"]);
    assert_eq!(releases, 0);
    let held: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM case_records, jsonb_array_elements(record->'steps') step
         WHERE step->>'kind'='HOLD_REVIEW' AND step->>'title'='Hold reviewed for release'
           AND step->>'result'='HELD' AND step->>'bank'='BCB')",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(held);
}

async fn student_fee_fixture(pool: &PgPool, release_needs_statement: bool) -> (Vec<String>, i64) {
    // Astra's StudentFee fixture, keeping the same bank records and reassessment.
    const ROOT: &str = "TX-sandbox-origin";
    const TRANSFER_AT: &str = "2041-05-01T10:00:00Z";
    const OUT_AT: &str = "2041-05-01T10:02:00Z";
    const CITY_NOW: &str = "2041-05-01T10:04:00Z";
    let posted = Arc::new(AtomicUsize::new(0));
    let active = Arc::new(AtomicBool::new(false));
    let captures = (posted.clone(), active.clone());
    let fixture = Router::new().fallback(move |request: Request| {
        let (posted, active) = captures.clone();
        async move {
            let path = request.uri().path();
            let hold = json!({"freeze_id":"sandbox-hold","account_id":"BC-target","amount":30,
                "kind":"TEMPORARY","status":"ACTIVE","basis":"synthetic-fraud-policy"});
            let (status, body) = if path.ends_with("/cases") {
                (200, json!({"case_id":"sandbox-case-0"}))
            } else if path.ends_with("/actions") {
                let n = posted.fetch_add(1, Ordering::SeqCst);
                (200, json!({"action_id":format!("sandbox-act-{n}"),"ready_at":"2041-05-01T10:55:00Z"}))
            } else if path.ends_with("/inbox") {
                (200, json!({"events":[]}))
            } else if path.ends_with(&format!("/transfers/{ROOT}")) {
                (200, json!({"ref":ROOT,"at":TRANSFER_AT,"amount":100,"memo":"",
                    "from_account":"DW-source","from_bank":"DOEL","to_account":"BC-target","to_bank":"BCB"}))
            } else if path.ends_with("/accounts/BC-target/transfers") {
                (200, json!({"account_id":"BC-target","transfers":[
                    {"ref":ROOT,"at":TRANSFER_AT,"dir":"IN","amount":100,"other_bank":"DOEL","other":"DW-source","dealt_before":false},
                    {"ref":"TX-sandbox-cash","at":OUT_AT,"dir":"OUT","amount":70,"other_bank":"CASH","other":"CASH"}
                ]}))
            } else if path.ends_with("/accounts/DW-source/transfers") {
                (200, json!({"account_id":"DW-source","transfers":[]}))
            } else if path.ends_with("/accounts/DW-source") {
                (200, json!({"account_id":"DW-source","bank":"DOEL","type":"PERSONAL","opened":"2038-01-01",
                    "view":"FULL","customer_id":"sandbox-caller","owner":"Synthetic","phone":"","balance":100,"monthly":[],"freezes":[]}))
            } else if path.ends_with("/accounts/BC-target") {
                (200, json!({"account_id":"BC-target","bank":"BCB","type":"PERSONAL","opened":"2038-01-01",
                    "view":"FULL","customer_id":"sandbox-recipient","owner":"Synthetic","phone":"","balance":200,
                    "monthly":[{"month":"2041-03","in":10,"out":9,"count":1},{"month":"2041-04","in":20,"out":18,"count":2}],
                    "freezes":if active.load(Ordering::SeqCst) {vec![hold]} else {vec![]}}))
            } else if path.ends_with("/freezes/sandbox-hold") {
                (200, hold)
            } else if path.ends_with("/sandbox-run") {
                (200,json!({"run_id":"sandbox-run","status":"RUNNING","at":CITY_NOW,
                    "ends_at":"2041-05-01T11:00:00Z","messages":[],"cases":[]}))
            } else {
                (404, json!({"error":"NOT_FOUND"}))
            };
            (axum::http::StatusCode::from_u16(status).unwrap(), Json(body))
        }
    });
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", socket.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(socket, fixture).await.unwrap() });
    sqlx::query(
        "INSERT INTO hydration_activation(singleton,city_url,city_instance,digest,ready)
                 VALUES(true,$1,'fraud-sandbox',repeat('0',64),true)",
    )
    .bind(&url)
    .execute(pool)
    .await
    .unwrap();
    let evidence = if release_needs_statement {
        vec!["ACCOUNT_CHECK", "STATEMENT"]
    } else {
        vec!["ACCOUNT_CHECK"]
    };
    let card = json!({"meta":{"id":"synthetic-fraud-policy","issuer":"BCB","title":"Synthetic policy","issued":"2040-01-01","effective":"2040-01-01"},
        "extraction":{"kind":"MANUAL",
            "temporary":{"quote":"Trace required for a 30 minute hold.","rule":{"evidence":["TRACE"],"additional":[],"split":"ONE_PER_CASE_ACCOUNT","minutes":30}},
            "confirm":{"quote":"Confirm with trace and signed statement before expiry.","rule":{"evidence":["TRACE","STATEMENT"],"additional":[],"before_expiry":true}},
            "release":{"quote":"Check the explanation against account records before release.","rule":{"evidence":evidence,"conditions":["Check the explanation against account records"]}}}});
    sqlx::query(
        "INSERT INTO rule_cards(scope,source_hash,issuer,document_id,card,cache_version)
                 VALUES('',sha256('fraud'::bytea),'BCB','synthetic-fraud-policy',$1,1)",
    )
    .bind(card)
    .execute(pool)
    .await
    .unwrap();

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
                .env("CITY_URL", &url)
                .env("CITY_KEY", "synthetic-local-only")
                .env("CITY_INSTANCE", "fraud-sandbox")
                .env("PORT", port.to_string())
                .env_remove("OPENAI_API_KEY")
                .env_remove("AI_DECISION_MODEL")
                .spawn()
                .unwrap(),
        )
    };
    let process = start();
    let client = reqwest::Client::new();
    let send = |body: Value| {
        client
            .post(format!("http://127.0.0.1:{port}/events"))
            .bearer_auth("synthetic-local-only")
            .json(&body)
            .send()
    };
    within(|| async {
        send(
            json!({"run_id":"sandbox-run","n":1,"kind":"RUN_STARTED","at":TRANSFER_AT,
        "starts_at":TRANSFER_AT,"ends_at":"2041-05-01T11:00:00Z","seconds_per_minute":9}),
        )
        .await
        .is_ok_and(|r| r.status().is_success())
    })
    .await;
    assert!(send(json!({"run_id":"sandbox-run","n":2,"kind":"MESSAGE","at":CITY_NOW,"id":"sandbox-message",
        "bank":"DOEL","customer":{"id":"sandbox-caller","name":"Synthetic","accounts":["DW-source"]},
        "text":"The transfer was not authorized.","attachments":[],"transfer_ref":ROOT}))
        .await.unwrap().status().is_success());
    let action_id = || {
        sqlx::query_scalar::<_, String>("SELECT city_action FROM engine_actions WHERE request->>'type'='REQUEST_FREEZE' AND state='pending'")
            .fetch_optional(pool)
    };
    within(|| async { action_id().await.unwrap().is_some() }).await;
    let freeze_action = action_id().await.unwrap().unwrap();
    active.store(true, Ordering::SeqCst);
    assert!(send(json!({"run_id":"sandbox-run","n":3,"kind":"ACTION_RESULT","at":CITY_NOW,"action_id":freeze_action,
        "result":{"status":"ACCEPTED","freeze_id":"sandbox-hold","kind":"TEMPORARY","expires_at":"2041-05-01T10:21:00Z"}}))
        .await.unwrap().status().is_success());
    within(|| async {
        sqlx::query_scalar::<_, bool>(
            "SELECT NOT dirty AND state->'record'->'freezes'->0->>'status'='ACTIVE' FROM engine_cases",
        )
        .fetch_one(pool)
        .await
        .unwrap_or(false)
    }).await;
    drop(process);
    let assessment: Value = sqlx::query_scalar("SELECT state->'assessments'->0 FROM engine_cases")
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(assessment["tier"], "INVOLVED");
    assert_eq!(assessment["independent_signals"], 2);
    sqlx::query("INSERT INTO engine_judgments(case_id,evidence_key,bank,requested_at,result)
        SELECT id,$1,'BCB',$2,$3 FROM engine_cases")
        .bind(assessment["key"].as_str().unwrap()).bind(CITY_NOW)
        .bind(json!({"validation":"VALIDATED","verdict":"honest","confidence":0.97,"outcome":"HONEST",
            "reason":"Synthetic judge used current account records.","citations":["current_trace","account_activity"]}))
        .execute(pool).await.unwrap();
    let _process = start();
    within(|| async { send(json!({"run_id":"sandbox-run","n":4,"kind":"CALLER_UPDATE","at":"2041-05-01T10:09:00Z",
        "message_id":"sandbox-message","info":"HOW_IT_HAPPENED","evidence_id":"ST-sandbox","text":"","attachments":[]}))
        .await.is_ok_and(|r| r.status().is_success()) }).await;
    within(|| async {
        sqlx::query_scalar::<_, bool>(
            "SELECT NOT dirty AND state->'assessments'->0->>'tier'='HONEST' FROM engine_cases",
        )
        .fetch_one(pool)
        .await
        .unwrap_or(false)
    })
    .await;
    if !release_needs_statement {
        within(|| async {
            sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM engine_actions WHERE request->>'type'='RELEASE_FREEZE' AND state='pending'",
            )
            .fetch_one(pool)
            .await
            .unwrap()
                == 1
        })
        .await;
    } else {
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    let releases: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM engine_actions WHERE request->>'type'='RELEASE_FREEZE'",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    server.abort();
    let verdicts = sqlx::query_scalar(
        "SELECT step->>'result' FROM case_records, jsonb_array_elements(record->'steps') step
        WHERE step->>'title'='Account assessed' ORDER BY (step->>'n')::bigint",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    (verdicts, releases)
}
