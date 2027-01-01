use axum::{Json, Router, extract::Request, http::StatusCode};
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

#[ignore = "requires disposable PostgreSQL"]
#[sqlx::test(migrations = "./migrations")]
async fn panel_add_message_504_no_effect(pool: PgPool) {
    add_message_after_504(pool, false).await;
}

#[ignore = "requires disposable PostgreSQL"]
#[sqlx::test(migrations = "./migrations")]
async fn panel_add_message_504_applied(pool: PgPool) {
    add_message_after_504(pool, true).await;
}

async fn add_message_after_504(pool: PgPool, applied: bool) {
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
            } else if path.ends_with("/cases/fixture-case/messages") {
                let key = request.headers()["Idempotency-Key"].clone();
                let bytes = axum::body::to_bytes(request.into_body(), 5000)
                    .await
                    .unwrap();
                let mut posts = posts.lock().unwrap();
                posts.push((key, bytes));
                if posts.len() == 1 {
                    return (
                        StatusCode::GATEWAY_TIMEOUT,
                        Json(json!({"error":"BANK_TIMEOUT"})),
                    );
                }
                json!({"case_id":"fixture-case"})
            } else {
                let mut cases = Vec::new();
                if opened.load(Ordering::SeqCst) {
                    let mut message_ids = vec!["fixture-message"];
                    if applied && !posts.lock().unwrap().is_empty() {
                        message_ids.push("followup-message");
                    }
                    cases.push(json!({
                        "case_id": "fixture-case",
                        "opened_at": "2040-05-01T10:00:00Z",
                        "closed_at": null,
                        "outcome": null,
                        "message_ids": message_ids,
                        "action_ids": [],
                        "freeze_ids": []
                    }));
                }
                json!({
                    "run_id": "fixture-run",
                    "status": "RUNNING",
                    "at": "2040-05-01T10:00:00Z",
                    "ends_at": "2040-05-01T11:00:00Z",
                    "messages": ["fixture-message", "followup-message"],
                    "cases": cases
                })
            };
            (StatusCode::OK, Json(body))
        }
    });
    let (process, server, send) = start_fixture(&pool, fixture).await;
    within(|| async {
        sqlx::query_scalar::<_, bool>("SELECT processed_at IS NOT NULL FROM city_events WHERE n=2")
            .fetch_one(&pool)
            .await
            .unwrap()
    })
    .await;
    let mut tx = lock_run(&pool).await;
    sqlx::query(
        "UPDATE engine_cases SET root_ref='TX-merge',
         state=jsonb_set(state,'{record,source_account}','\"BC-origin\"'::jsonb)",
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();

    let followup = json!({
        "run_id": "fixture-run",
        "n": 3,
        "kind": "MESSAGE",
        "at": "2040-05-01T10:01:00Z",
        "id": "followup-message",
        "bank": "DOEL",
        "customer": {"id": "fixture-caller", "name": "Synthetic caller", "accounts": ["BC-origin"]},
        "text": "Following up on unauthorized transfer TX-merge.",
        "attachments": [],
        "transfer_ref": "TX-merge"
    });
    assert!(send(followup).send().await.unwrap().status().is_success());

    within(|| async {
        sqlx::query_scalar::<_, bool>("SELECT processed_at IS NOT NULL FROM city_events WHERE n=3")
            .fetch_one(&pool)
            .await
            .unwrap()
    })
    .await;
    let linked: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM engine_callers WHERE message_id='followup-message'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let posts = posts.lock().unwrap();
    assert_eq!(linked, 1);
    assert_eq!(posts.len(), if applied { 1 } else { 2 });
    if !applied {
        assert_eq!(posts[0], posts[1]);
    }
    drop(process);
    server.abort();
}

#[ignore = "requires disposable PostgreSQL"]
#[sqlx::test(migrations = "./migrations")]
async fn panel_close_504_partial_snapshot_no_rearm(pool: PgPool) {
    let opened = Arc::new(AtomicBool::new(false));
    let posts = Arc::new(AtomicUsize::new(0));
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
                posts.fetch_add(1, Ordering::SeqCst);
                return (
                    StatusCode::GATEWAY_TIMEOUT,
                    Json(json!({"error":"BANK_TIMEOUT"})),
                );
            } else {
                let mut cases = Vec::new();
                if opened.load(Ordering::SeqCst) {
                    // Intentionally omit closed_at and outcome keys to simulate a partial snapshot.
                    cases.push(json!({
                        "case_id": "fixture-case",
                        "opened_at": "2040-05-01T10:00:00Z",
                        "message_ids": ["fixture-message"],
                        "action_ids": [],
                        "freeze_ids": []
                    }));
                }
                json!({
                    "run_id": "fixture-run",
                    "status": "RUNNING",
                    "at": "2040-05-01T10:00:00Z",
                    "ends_at": "2040-05-01T11:00:00Z",
                    "messages": ["fixture-message"],
                    "cases": cases
                })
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
    let write_state: String =
        sqlx::query_scalar("SELECT state FROM city_writes WHERE intent LIKE 'close:%' LIMIT 1")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(write_state, "uncertain");
    assert_eq!(posts.load(Ordering::SeqCst), 1);
    drop(process);
    server.abort();
}

#[ignore = "requires disposable PostgreSQL"]
#[sqlx::test(migrations = "./migrations")]
async fn panel_gateway_applied_freeze(pool: PgPool) {
    gateway_applied_freeze(pool, FreezeCase::Unique).await;
}

#[ignore = "requires disposable PostgreSQL"]
#[sqlx::test(migrations = "./migrations")]
async fn panel_gateway_applied_freeze_two_intents(pool: PgPool) {
    gateway_applied_freeze(pool, FreezeCase::Duplicate).await;
}

#[ignore = "requires disposable PostgreSQL"]
#[sqlx::test(migrations = "./migrations")]
async fn panel_gateway_rejected_freeze_not_bound(pool: PgPool) {
    gateway_applied_freeze(pool, FreezeCase::Rejected).await;
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FreezeCase {
    Unique,
    Duplicate,
    Rejected,
}

async fn gateway_applied_freeze(pool: PgPool, mode: FreezeCase) {
    let opened = Arc::new(AtomicUsize::new(0));
    let captured = opened.clone();
    let actions = Arc::new(AtomicUsize::new(0));
    let captured_actions = actions.clone();
    let action_reads = Arc::new(AtomicUsize::new(0));
    let captured_action_reads = action_reads.clone();
    let freeze_reads = Arc::new(AtomicUsize::new(0));
    let captured_freeze_reads = freeze_reads.clone();
    let fixture = Router::new().fallback(move |request: Request| {
        let opened = captured.clone();
        let actions = captured_actions.clone();
        let action_reads = captured_action_reads.clone();
        let freeze_reads = captured_freeze_reads.clone();
        async move {
            let path = request.uri().path().to_owned();
            let extra=json!({"freeze_id":"applied-hold","account_id":"BC-synthetic","amount":7,"kind":"PERMANENT","status":"ACTIVE","basis":"synthetic-policy"});
            let accepted=json!({"status":"ACCEPTED","freeze_id":"applied-hold","kind":"PERMANENT"});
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
                    Some("REQUEST_FREEZE")=>{
                       assert_eq!(body["amount"],7);
                       if actions.fetch_add(1,Ordering::SeqCst)==2 {
                           return (axum::http::StatusCode::GATEWAY_TIMEOUT,Json(json!({"error":"BANK_TIMEOUT"})));
                       }
                       return (axum::http::StatusCode::OK,Json(json!({"action_id":"alreadysent","ready_at":"2040-05-01T10:00:00Z"})));
                    },
                    Some("CONFIRM_FREEZE")=>assert_eq!(body["freeze_id"],"fixture-freeze"),
                    _=>panic!("fixture received an unauthorized action"),
                }
                let n = actions.fetch_add(1, Ordering::SeqCst);
                json!({"action_id":format!("fixture-action-{n}"),"ready_at":"2040-05-01T10:01:00Z"})
            }
            else if path.ends_with("/accounts/BC-synthetic/transfers") {json!({"account_id":"BC-synthetic","transfers":[]})}
            else if path.ends_with("/accounts/BC-synthetic") {json!({"account_id":"BC-synthetic","bank":"BCB",
                "type":"PERSONAL","opened":"2040-01-01","monthly":[],"view":"FULL","customer_id":"fixture-customer",
                "owner":"Synthetic","phone":"","balance":12,"freezes":if actions.load(Ordering::SeqCst)>=3 { vec![freeze,extra] } else { vec![freeze] }})}
            else if path.ends_with("/freezes/fixture-freeze"){freeze}
            else if path.ends_with("/freezes/applied-hold"){
                if freeze_reads.fetch_add(1, Ordering::SeqCst) == 0 {
                    return (axum::http::StatusCode::GATEWAY_TIMEOUT, Json(json!({"error":"BANK_TIMEOUT"})));
                }
                extra
            }
            else if path.ends_with("/actions/alreadysent"){
                if action_reads.fetch_add(1, Ordering::SeqCst) == 0 {
                    return (axum::http::StatusCode::SERVICE_UNAVAILABLE, Json(json!({"error":"BANK_UNAVAILABLE"})));
                }
                json!({"action_id":"alreadysent","case_id":"fixture-case","type":"REQUEST_FREEZE","started_at":"2040-05-01T10:00:00Z","ready_at":"2040-05-01T10:06:00Z","result":accepted})}
            else if actions.load(Ordering::SeqCst)>=3 {json!({"run_id":"fixture-run","status":"RUNNING","at":"2040-05-01T10:06:01Z","ends_at":"2040-05-01T11:00:00Z","messages":["fixture-message"],"cases":[{"case_id":"fixture-case","opened_at":"2040-05-01T10:00:00Z","closed_at":null,"outcome":null,"message_ids":["fixture-message"],"action_ids":["fixture-action-0","fixture-action-1","alreadysent"],"freeze_ids":["fixture-freeze","applied-hold"]}]})}
            else { json!({"run_id":"fixture-run","status":"RUNNING","at":"2040-05-01T10:00:00Z","ends_at":"2040-05-01T11:00:00Z","messages":[],"cases":[]}) };
            (axum::http::StatusCode::OK, Json(json))
        }
    });
    insert_policy(&pool).await;
    let (process, server, send) = start_fixture(&pool, fixture).await;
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
    let money = json!([{"ref":"TX-synthetic","from":"BC-origin","to":"BC-synthetic","from_bank":"BCB","to_bank":"BCB"}]);
    sqlx::query("UPDATE engine_cases SET state=jsonb_set(jsonb_set(jsonb_set(state,'{record,money}',$1),'{assessments}',$2),'{record,freezes}',$3)")
        .bind(money)
        .bind(json!([{"bank":"BCB","account":"BC-synthetic","key":"fixture-assessed","tier":"INVOLVED","model_involved":false,"model_checked":true,"independent_signals":2}]))
        .bind(json!([{"id":"fixture-freeze","account":"BC-synthetic","bank":"BCB","amount":4,"kind":"TEMPORARY",
            "status":"ACTIVE","basis":"synthetic-policy","at":"2040-05-01T10:00:00Z","rule_minutes":20}]))
        .execute(&mut *tx)
        .await
        .unwrap();
    let request = json!({"type":"REQUEST_FREEZE","account_id":"BC-synthetic","amount":7,"basis":"synthetic-policy",
        "retained":11,"evidence":["TX-synthetic"],"checked_at":"2040-05-01T10:00:00Z",
        "assessment":"fixture-assessed","temporary":false});
    sqlx::query("INSERT INTO engine_actions(case_id,purpose,bank,request) SELECT id,'eligible','BCB',$1 FROM engine_cases")
        .bind(request).execute(&mut *tx).await.unwrap();
    tx.commit().await.unwrap();

    within(|| async {
        sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM city_writes w JOIN engine_actions a
             ON w.intent='engine-action:'||a.id WHERE a.purpose='eligible' AND w.state='uncertain')",
        ).fetch_one(&pool).await.unwrap()
    }).await;
    if mode == FreezeCase::Duplicate {
        let mut tx = lock_run(&pool).await;
        sqlx::query(
            "UPDATE engine_cases SET state=jsonb_set(state,'{record,unsure}','false'::jsonb)",
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        sqlx::query("UPDATE case_records SET record=jsonb_set(record,'{unsure}','false'::jsonb)")
            .execute(&mut *tx)
            .await
            .unwrap();
        sqlx::query(
            "WITH other AS (
                INSERT INTO engine_actions(case_id,purpose,bank,request)
                SELECT case_id,'other',bank,request FROM engine_actions WHERE purpose='eligible'
                RETURNING id,case_id
             )
             INSERT INTO city_writes(run_id,intent,target,digest,state)
             SELECT c.run_id,'engine-action:'||other.id,w.target,w.digest,'uncertain'
             FROM other JOIN engine_cases c ON c.id=other.case_id
             JOIN engine_actions a ON a.case_id=c.id AND a.purpose='eligible'
             JOIN city_writes w ON w.run_id=c.run_id AND w.intent='engine-action:'||a.id",
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }

    let payload = if mode == FreezeCase::Rejected {
        json!({"status":"REJECTED","reason":"INSUFFICIENT_FUNDS"})
    } else {
        json!({"status":"ACCEPTED","freeze_id":"applied-hold","kind":"PERMANENT"})
    };
    let result = json!({"run_id":"fixture-run","n":3,"kind":"ACTION_RESULT","at":"2040-05-01T10:06:00Z","action_id":"alreadysent","result":payload});
    assert!(send(result).send().await.unwrap().status().is_success());
    within(|| async {
        sqlx::query_scalar::<_, bool>("SELECT processed_at IS NOT NULL FROM city_events WHERE n=3")
            .fetch_one(&pool)
            .await
            .unwrap()
    })
    .await;
    type ActionRow = (String, Option<String>, Option<String>, Option<String>);
    let rows: Vec<ActionRow> = sqlx::query_as(
        "SELECT state,city_action,ready_city,summary->>'status' FROM engine_actions WHERE purpose IN ('eligible','other') ORDER BY id",
    ).fetch_all(&pool).await.unwrap();
    let reserved: i64 = sqlx::query_scalar(
        "SELECT COALESCE(SUM((request->>'amount')::bigint),0)::bigint FROM engine_actions
         WHERE request->>'type'='REQUEST_FREEZE' AND state IN ('queued','pending')",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let record: Value = sqlx::query_scalar("SELECT record FROM case_records")
        .fetch_one(&pool)
        .await
        .unwrap();
    let holds = record["freezes"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["id"] == "applied-hold")
        .collect::<Vec<_>>();
    match mode {
        FreezeCase::Duplicate => {
            assert_eq!(
                rows,
                vec![("done".to_owned(), None, None, Some("UNCERTAIN".to_owned())); 2]
            );
            assert_eq!(reserved, 0);
            assert_eq!(record["unsure"], json!(true));
            assert!(holds.is_empty());
            assert!(
                record["steps"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|step| step["kind"] == "REQUEST_FREEZE" && step["result"] == "UNCERTAIN"),
                "expected an uncertain freeze step"
            );
            assert!(action_reads.load(Ordering::SeqCst) >= 2);
            assert!(freeze_reads.load(Ordering::SeqCst) >= 2);
        }
        FreezeCase::Rejected => {
            assert_eq!(rows, vec![("queued".to_owned(), None, None, None)]);
            assert!(holds.is_empty());
            assert_eq!(action_reads.load(Ordering::SeqCst), 0);
            assert_eq!(freeze_reads.load(Ordering::SeqCst), 0);
        }
        FreezeCase::Unique => {
            assert_eq!(
                rows,
                vec![(
                    "done".to_owned(),
                    Some("alreadysent".to_owned()),
                    Some("2040-05-01T10:06:00Z".to_owned()),
                    Some("ACCEPTED".to_owned())
                )]
            );
            assert_eq!(holds.len(), 1);
            assert_eq!(holds[0]["kind"], "PERMANENT");
            assert_eq!(holds[0]["amount"], 7);
            assert!(action_reads.load(Ordering::SeqCst) >= 2);
            assert!(freeze_reads.load(Ordering::SeqCst) >= 2);
        }
    }
    assert_eq!(actions.load(Ordering::SeqCst) - 2, 1);
    drop(process);
    server.abort();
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

async fn insert_policy(pool: &PgPool) {
    let card = json!({"meta":{"id":"synthetic-policy","issuer":"BCB","title":"Fixture policy","issued":"2040-01-01","effective":"2040-01-01"},
        "extraction":{"kind":"MANUAL",
            "permanent":{"quote":"Trace required; split requests allowed.","rule":{"evidence":["TRACE"],"additional":[],"split":"ALLOWED"}},
            "temporary":{"quote":"Trace required; temporary holds last 20 minutes.","rule":{"evidence":["TRACE"],"additional":[],"split":"ALLOWED","minutes":20,"renewable":false}},
            "confirm":{"quote":"Trace required.","rule":{"evidence":["TRACE"],"additional":[],"before_expiry":false}},
            "release":{"quote":"Bank check required.","rule":{"evidence":["ACCOUNT_CHECK"],"conditions":[]}}}});
    sqlx::query("INSERT INTO rule_cards(scope,source_hash,issuer,document_id,card,cache_version) VALUES('',sha256('fixture'::bytea),'BCB','synthetic-policy',$1,1)")
        .bind(card).execute(pool).await.unwrap();
}

async fn lock_run(pool: &PgPool) -> sqlx::Transaction<'_, sqlx::Postgres> {
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock(-id) FROM city_runs")
        .execute(&mut *tx)
        .await
        .unwrap();
    tx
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
