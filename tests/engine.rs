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
            "permanent":{"quote":"Trace required; split requests allowed.","rule":{"evidence":["TRACE"],"additional":[],"split":"ALLOWED"}},
            "temporary":{"quote":"Trace required; temporary holds last 20 minutes.","rule":{"evidence":["TRACE"],"additional":[],"split":"ALLOWED","minutes":20,"renewable":false}},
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
    let mut tx = lock_run(&pool).await;
    let money = json!([{"ref":"TX-synthetic","from":"BC-origin","to":"BC-synthetic","from_bank":"BCB","to_bank":"BCB"}]);
    sqlx::query("UPDATE engine_cases SET state=jsonb_set(
        jsonb_set(jsonb_set(jsonb_set(state,'{record,money}',$1),'{assessments}',$2),'{record,freezes}',$3),
        '{record,unsure}','true')")
        .bind(money)
        .bind(json!([{"bank":"BCB","account":"BC-synthetic","key":"fixture-assessed","tier":"INVOLVED","model_involved":false,"model_checked":true,"independent_signals":2}]))
        .bind(json!([{"id":"fixture-freeze","account":"BC-synthetic","bank":"BCB","amount":4,"kind":"TEMPORARY",
            "status":"ACTIVE","basis":"synthetic-policy","at":"2040-05-01T10:00:00Z","rule_minutes":20}]))
        .execute(&mut *tx)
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
            .bind(purpose).bind(request).execute(&mut *tx).await.unwrap();
    }
    tx.commit().await.unwrap();
    let finished = tokio::time::timeout(Duration::from_secs(12), async {
        loop {
            let done = sqlx::query_scalar::<_,i64>("SELECT count(*) FROM engine_actions WHERE (purpose IN ('oversized','unverified-release') AND state='done')
                OR (purpose IN ('eligible','confirmation') AND state='pending')")
                .fetch_one(&pool).await.unwrap() == 4;
            if done { break; }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }).await;
    if finished.is_err() {
        let states: Vec<(String, String, Value)> = sqlx::query_as(
            "SELECT purpose,state,coalesce(summary,'{}'::jsonb) FROM engine_actions ORDER BY id",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        panic!("dispatch fixture failed: {states:?}");
    }
    assert_eq!(actions.load(Ordering::SeqCst), 4);
    drop(process);

    let freeze_action: String =
        sqlx::query_scalar("SELECT city_action FROM engine_actions WHERE purpose='eligible'")
            .fetch_one(&pool)
            .await
            .unwrap();
    let process = start();
    let result = json!({"run_id":"fixture-run","n":3,"kind":"ACTION_RESULT",
        "at":"2040-05-01T10:01:00Z","action_id":"fixture-action-1",
        "result":{"status":"AVAILABLE","evidence_id":"ST-fixture","text":"synthetic private answer","attachments":[]}});
    let accepted = json!({"run_id":"fixture-run","n":4,"kind":"ACTION_RESULT",        "at":"2040-05-01T10:02:00Z","action_id":freeze_action,"result":{"status":"ACCEPTED","freeze_id":"fixture-freeze-new","kind":"TEMPORARY"}});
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
    assert_eq!(record["unsure"], false);
    assert!(
        record["freezes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|hold| hold["id"] == "fixture-freeze-new" && hold["at"] == "2040-05-01T10:02:00Z")
    );
    assert_eq!(record["cash_out"], 0);
    assert!(
        record["steps"]
            .as_array()
            .unwrap()
            .iter()
            .any(|step| step["result"] == "AVAILABLE")
    );
    assert_eq!(record["callers"][0]["name"], "Synthetic caller");
    assert_eq!(record["talk"][0]["from"], "CALLER");
    let talk = record["talk"].as_array().unwrap();
    assert!(talk.iter().any(
        |turn| turn["from"] == "US" && turn["text"] == "Can you share the transfer reference?"
    ));
    assert!(talk.iter().any(|turn| turn["from"] == "CALLER"
        && turn["text"] == "synthetic private answer"
        && turn["evidence"] == json!(["ST-fixture"])));
    assert!(talk.iter().any(|turn| turn["from"] == "CALLER"
        && turn["text"] == "synthetic private update"
        && turn["evidence"] == json!(["ST-fixture-later"])));
    assert_eq!(talk.last().unwrap()["from"], "US");
    assert!(!record["steps"].to_string().contains("synthetic private"));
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
    ZeroRetained,
    HeldPassThrough,
    OfficerCorrection,
    SharedCollector,
    SharedOrdinary,
    SharedUnsure,
    VagueBanglish,
    OrdinaryShop,
    PriorFriend,
    CallerSimSwap,
    Statement,
    ExpiredWatch,
    TransientWatch,
    MissingStory,
    MalformedAction,
    DecisionPromote,
    DecisionOff,
    DecisionDual,
    DecisionUnsureRelease,
    DecisionUnsureNoRelease,
    DecisionHonest,
    DecisionOutage,
    DecisionUnclear,
    DecisionBothUnclear,
    DecisionUnclearSolHonest,
    TwoSignals,
    StudentFee,
    NoRelease,
    OneSignalConfirmed,
    NewSalary,
    Repayment,
    PurchaseDispute,
    UnsupportedReport,
    Renewable,
    NoRenewal,
    BusinessRapid,
    PriorRapid,
    SimShop,
    FalseEarlySim,
    NormalWork,
    RapidCrossLanguage,
    PassThrough,
    DormantOutlier,
    GiftPool,
    YearlyFee,
    SalaryCashOut,
    UpstreamUnclear,
    UpstreamUnavailable,
    UpstreamInterrupted,
    UpstreamNoRelease,
    UpstreamReleaseNeedsStatement,
    UpstreamMerchant,
    UpstreamPrior,
    UpstreamHonest,
    UpstreamHonestUncertain,
    SingleSignalUnclear,
    RegularSellerWithdrawal,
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
    fraud_fixture(pool, FraudCase::ExpiredWatch, "SUSPECTED", None).await;
}

#[ignore = "requires disposable PostgreSQL"]
#[sqlx::test(migrations = "./migrations")]
async fn confirms_two_signal_hold_after_restart_before_credible_expiry(pool: PgPool) {
    fraud_fixture(pool, FraudCase::TwoSignals, "INVOLVED", Some(30)).await;
}

macro_rules! invented_cases {
    ($($name:ident: $scenario:ident, $tier:literal, $amount:expr, $variation:expr;)*) => {$(
        #[ignore = "requires disposable PostgreSQL"]
        #[sqlx::test(migrations = "./migrations")]
        async fn $name(pool: PgPool) {
            varied_fraud_fixture(pool, FraudCase::$scenario, $tier, $amount, $variation).await;
        }
    )*};
}

invented_cases! {
    repayment_with_bank_history: Repayment, "HONEST", None, 25;
    new_salary_with_existing_payer: NewSalary, "HONEST", None, 40;
    purchase_dispute_with_verified_merchant: PurchaseDispute, "UNCERTAIN", None, 10;
    unsupported_unauthorized_transfer_report: UnsupportedReport, "UNCERTAIN", None, 15;
    no_freeze_against_shop_with_fast_payout: BusinessRapid, "UNCERTAIN", None, 65;
    no_freeze_against_prior_counterparty_with_fast_payout: PriorRapid, "HONEST", None, 45;
    sim_change_does_not_veto_merchant_protection: SimShop, "UNCERTAIN", None, 35;
    stale_sim_change_does_not_support_hold: FalseEarlySim, "UNCERTAIN", None, 55;
    ordinary_work_transfer_without_corroboration: NormalWork, "UNCERTAIN", None, 75;
    second_repayment_with_different_amount_and_language: Repayment, "HONEST", None, 80;
    second_purchase_dispute_with_different_amount_and_language: PurchaseDispute, "UNCERTAIN", None, 90;
    fast_outflow_with_bangla_report: RapidCrossLanguage, "SUSPECTED", Some(60), 30;
    fast_outflow_with_banglish_report: RapidCrossLanguage, "SUSPECTED", Some(70), 40;
    sim_swap_with_bangla_report: CallerSimSwap, "SUSPECTED", Some(120), 20;
    sim_swap_with_banglish_report: CallerSimSwap, "SUSPECTED", Some(150), 50;
    varied_statement_bank_permanent: Statement, "SUSPECTED", Some(180), 80;
    renewable_hold_has_one_replacement: Renewable, "SUSPECTED", Some(100), 0;
    nonrenewable_hold_cannot_be_replaced: NoRenewal, "SUSPECTED", Some(100), 0;
    repeated_pass_through_supports_initial_permanent_freeze: PassThrough, "INVOLVED", Some(145), 45;
    dormant_outlier_checks_both_ranges_and_holds_traced_amount: DormantOutlier, "SUSPECTED", Some(650), 550;
    pooled_gift_is_not_two_separate_pass_throughs: GiftPool, "UNCERTAIN", None, 25;
    yearly_fee_from_known_payer_is_not_a_novel_credit: YearlyFee, "HONEST", None, 50;
    one_salary_cashed_out_same_evening_is_not_repeated_pass_through: SalaryCashOut, "UNCERTAIN", None, 45;
    student_fee_judged_ordinary_releases_and_never_confirms: StudentFee, "INVOLVED", Some(30), 0;
    two_signals_without_release_route_do_not_confirm: NoRelease, "INVOLVED", Some(30), 0;
    one_signal_and_validated_involvement_confirm: OneSignalConfirmed, "SUSPECTED", Some(30), 0;
    missing_story_requests_amount_and_time_without_blocking_second_case: MissingStory, "SUSPECTED", None, 0;
    malformed_action_does_not_stop_the_next_queued_action: MalformedAction, "UNCERTAIN", None, 0;
    transient_lookup_retries_and_only_success_consumes_watch_expiry: TransientWatch, "SUSPECTED", None, 0;
    decision_model_promotes_uncertain_only_to_a_temporary_hold: DecisionPromote, "UNCERTAIN", None, 0;
    decision_model_result_is_ignored_when_switch_is_unset: DecisionOff, "UNCERTAIN", None, 0;
    permanent_decision_without_undo_requires_both_models: DecisionDual, "SUSPECTED", None, 0;
    unsure_sol_allows_permanent_only_when_release_is_available: DecisionUnsureRelease, "SUSPECTED", None, 0;
    unsure_sol_without_release_does_not_permanently_freeze: DecisionUnsureNoRelease, "SUSPECTED", None, 0;
    honest_sol_vetoes_permanent_even_when_release_is_available: DecisionHonest, "SUSPECTED", None, 0;
    unavailable_decision_model_preserves_sol_only_permanent_path: DecisionOutage, "SUSPECTED", None, 0;
    unclear_decision_uses_sol_for_permanent_freeze: DecisionUnclear, "SUSPECTED", None, 0;
    unclear_decision_and_unclear_sol_do_not_freeze_permanently: DecisionBothUnclear, "SUSPECTED", None, 0;
    unclear_decision_and_honest_sol_veto_permanent_freeze: DecisionUnclearSolHonest, "SUSPECTED", None, 0;
    zero_retained_pass_through_skips_judgment: ZeroRetained, "SUSPECTED", None, 0;
    zero_retained_account_with_temporary_hold_is_judged_and_confirmed: HeldPassThrough, "SUSPECTED", Some(30), 0;
    officer_correction_reaches_sol_and_blocks_code_only_permanence: OfficerCorrection, "INVOLVED", None, 0;
    shared_downstream_collector_links_cases_both_ways: SharedCollector, "SUSPECTED", None, 0;
    shared_ordinary_downstream_shop_does_not_link_cases: SharedOrdinary, "HONEST", None, 0;
    shared_unsure_downstream_shop_does_not_link_cases: SharedUnsure, "UNCERTAIN", None, 0;
    second_hop_can_be_frozen_after_unclear_sol: UpstreamUnclear, "SUSPECTED", None, 0;
    second_hop_is_not_frozen_when_sol_is_unavailable: UpstreamUnavailable, "SUSPECTED", None, 0;
    second_hop_is_not_frozen_when_sol_is_interrupted: UpstreamInterrupted, "SUSPECTED", None, 0;
    second_hop_requires_a_release_rule: UpstreamNoRelease, "SUSPECTED", None, 0;
    second_hop_does_not_wait_for_release_statement: UpstreamReleaseNeedsStatement, "SUSPECTED", None, 0;
    second_hop_merchant_is_protected: UpstreamMerchant, "UNCERTAIN", None, 0;
    second_hop_with_earlier_dealings_is_protected: UpstreamPrior, "HONEST", None, 0;
    second_hop_validated_honest_sol_blocks_freeze: UpstreamHonest, "SUSPECTED", None, 0;
    second_hop_uncertain_honest_sol_blocks_freeze: UpstreamHonestUncertain, "SUSPECTED", None, 0;
    permanent_only_single_signal_stays_unfrozen_after_unclear_sol: SingleSignalUnclear, "SUSPECTED", None, 0;
    regular_seller_withdrawing_first_time_buyer_not_permanently_frozen: RegularSellerWithdrawal, "SUSPECTED", None, 0;
}

async fn fraud_fixture(pool: PgPool, scenario: FraudCase, tier: &str, expected: Option<i64>) {
    varied_fraud_fixture(pool, scenario, tier, expected, 0).await;
}

async fn varied_fraud_fixture(
    pool: PgPool,
    scenario: FraudCase,
    tier: &str,
    expected: Option<i64>,
    variation: i64,
) {
    const ROOT: &str = "TX-sandbox-origin";
    const TRANSFER_AT: &str = "2041-05-01T10:00:00Z";
    const OUT_AT: &str = "2041-05-01T10:02:00Z";
    const CITY_NOW: &str = "2041-05-01T10:04:00Z";
    const HOP: &str = "TX-sandbox-hop";
    const SECOND_ROOT: &str = "TX-sandbox-origin-2";
    const SECOND_HOP: &str = "TX-sandbox-hop-2";
    const SECOND_OUT_AT: &str = "2041-05-01T10:03:00Z";
    let shared = matches!(
        scenario,
        FraudCase::SharedCollector | FraudCase::SharedOrdinary | FraudCase::SharedUnsure
    );
    let upstream = shared || matches!(
        scenario,
        FraudCase::UpstreamUnclear
            | FraudCase::UpstreamUnavailable
            | FraudCase::UpstreamInterrupted
            | FraudCase::UpstreamNoRelease
            | FraudCase::UpstreamReleaseNeedsStatement
            | FraudCase::UpstreamMerchant
            | FraudCase::UpstreamPrior
            | FraudCase::UpstreamHonest
            | FraudCase::UpstreamHonestUncertain
    );
    let permanent_review = upstream && !shared
        || matches!(
            scenario,
            FraudCase::SingleSignalUnclear | FraudCase::RegularSellerWithdrawal
        );
    let posted = Arc::new(std::sync::Mutex::new(Vec::<Value>::new()));
    let cleared = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let active = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let cases_opened = Arc::new(AtomicUsize::new(0));
    let lookup = Arc::new(AtomicUsize::new(0));
    let dual_review = matches!(
        scenario,
        FraudCase::DecisionDual
            | FraudCase::DecisionUnsureRelease
            | FraudCase::DecisionUnsureNoRelease
            | FraudCase::DecisionHonest
            | FraudCase::DecisionOutage
            | FraudCase::DecisionUnclear
            | FraudCase::DecisionBothUnclear
            | FraudCase::DecisionUnclearSolHonest
    );
    let captures = (
        posted.clone(),
        cleared.clone(),
        active.clone(),
        cases_opened,
        lookup.clone(),
    );
    let fixture = Router::new().fallback(move |request: Request| {
        let (posted, cleared, active, cases_opened, lookup) = captures.clone();
        async move {
            let prior_discovered = cleared.load(Ordering::SeqCst);
            let amount = 100 + variation;
            let hold = json!({"freeze_id":"sandbox-hold","account_id":"BC-target","amount":expected.unwrap_or_default(),
                "kind":"TEMPORARY","status":if scenario == FraudCase::HeldPassThrough {"UNDER_REVIEW"} else {"ACTIVE"},"basis":"synthetic-fraud-policy"});
            let cash = if matches!(scenario, FraudCase::ExpiredWatch | FraudCase::TransientWatch | FraudCase::ZeroRetained)
                || scenario == FraudCase::HeldPassThrough && active.load(Ordering::SeqCst) { amount } else { 70 };
            let path = request.uri().path().to_owned();
            let (root, hop, out_at, payer, mule, caller) =
                if shared && (path.ends_with("-2") || path.ends_with("-2/transfers")) {
                    (SECOND_ROOT, SECOND_HOP, SECOND_OUT_AT, "DW-source-2", "BC-intermediate-2", "sandbox-caller-2")
                } else {
                    (ROOT, HOP, OUT_AT, "DW-source", "BC-intermediate", "sandbox-caller")
                };
            let (status, body) = if path.ends_with("/cases") {
                let n = cases_opened.fetch_add(1, Ordering::SeqCst);
                (200, json!({"case_id":format!("sandbox-case-{n}")}))
            } else if path.ends_with("/actions") {
                let bytes = axum::body::to_bytes(request.into_body(), 5000).await.unwrap();
                let body: Value = serde_json::from_slice(&bytes).unwrap();
                let mut posted = posted.lock().unwrap();
                let n = posted.len();
                posted.push(body);
                (200, json!({"action_id":format!("sandbox-act-{n}"),"ready_at":"2041-05-01T10:55:00Z"}))
            } else if scenario == FraudCase::NormalWork && path.ends_with("/close") {
                (200, json!({"case_id":"sandbox-case-0","outcome":"LOST"}))
            } else if path.ends_with("/inbox") {
                (200, json!({"events":[]}))
            } else if path.ends_with(&format!("/transfers/{root}")) {
                if scenario == FraudCase::TransientWatch && lookup.compare_exchange(1, 2, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
                    (503, json!({}))
                } else {
                    (200, json!({"ref":root,"at":TRANSFER_AT,"amount":amount,"memo":"",
                        "from_account":payer,"from_bank":"DOEL",
                        "to_account":if upstream {mule} else {"BC-target"},"to_bank":"BCB"}))
                }
            } else if upstream && path.ends_with(&format!("/transfers/{hop}")) {
                (200, json!({"ref":hop,"at":out_at,"amount":amount,"memo":"",
                    "from_account":mule,"from_bank":"BCB","to_account":"BC-target","to_bank":"BCB"}))
            } else if upstream && path.ends_with(&format!("/accounts/{mule}/transfers")) {
                (200, json!({"account_id":mule,"transfers":[
                    {"ref":root,"at":TRANSFER_AT,"dir":"IN","amount":amount,
                        "other_bank":"DOEL","other":payer,"dealt_before":false},
                    {"ref":hop,"at":out_at,"dir":"OUT","amount":amount,
                        "other_bank":"BCB","other":"BC-target"}
                ]}))
            } else if upstream && path.ends_with(&format!("/accounts/{mule}")) {
                (200, json!({"account_id":mule,"bank":"BCB","type":"PERSONAL",
                    "opened":"2041-04-30","view":"FULL",
                    "customer_id":if mule == "BC-intermediate-2" {"sandbox-intermediate-2"} else {"sandbox-intermediate"},
                    "owner":"Synthetic","phone":"","balance":0,"monthly":[],"freezes":[]}))
            } else if path.ends_with("/transfers/TX-sandbox-cash") {
                (200,                     json!({"ref":"TX-sandbox-cash","at":OUT_AT,"amount":cash,"memo":"",
                    "from_account":"BC-target","from_bank":"BCB","to_account":"CASH","to_bank":"CASH"}))
            } else if path.ends_with("/accounts/BC-target/transfers") {
                let prior = matches!(scenario, FraudCase::PriorFriend | FraudCase::Repayment | FraudCase::NewSalary | FraudCase::PriorRapid | FraudCase::YearlyFee) || prior_discovered;
                let mut history = if upstream {
                    vec![json!({"ref":HOP,"at":OUT_AT,"dir":"IN","amount":amount,"other_bank":"BCB",
                        "other":"BC-intermediate","dealt_before":matches!(scenario, FraudCase::UpstreamPrior | FraudCase::SharedOrdinary)})]
                } else {
                    vec![json!({"ref":ROOT,"at":TRANSFER_AT,"dir":"IN","amount":amount,
                        "other_bank":"DOEL","other":"DW-source","dealt_before":prior})]
                };
                if shared {
                    history.push(json!({"ref":SECOND_HOP,"at":SECOND_OUT_AT,"dir":"IN","amount":amount,
                        "other_bank":"BCB","other":"BC-intermediate-2","dealt_before":scenario == FraudCase::SharedOrdinary}));
                }
                if prior {
                    history.push(json!({"ref":"TX-sandbox-old",
                        "at":if scenario == FraudCase::YearlyFee { "2040-05-01T08:00:00Z" } else { "2041-04-27T08:00:00Z" },
                        "dir":if scenario == FraudCase::YearlyFee { "IN" } else { "OUT" },
                        "amount":17,"other_bank":"DOEL","other":"DW-source"}));
                }
                if matches!(scenario, FraudCase::PassThrough | FraudCase::GiftPool | FraudCase::SalaryCashOut) {
                    history.push(json!({"ref":"TX-old-credit-a","at":"2041-05-01T08:27:00Z","dir":"IN","amount":290,
                        "other_bank":"DOEL","other":"DW-earlier-a","dealt_before":false}));
                    if scenario != FraudCase::GiftPool {
                        history.push(json!({"ref":"TX-old-cash-a","at":"2041-05-01T08:45:00Z","dir":"OUT",
                            "amount":265,"other_bank":"CASH","other":"CASH"}));
                    }
                    if scenario != FraudCase::SalaryCashOut {
                        history.extend([
                            json!({"ref":"TX-old-credit-b","at":"2041-05-01T09:11:00Z","dir":"IN","amount":188,
                                "other_bank":"DOEL","other":"DW-earlier-b","dealt_before":false}),
                            json!({"ref":"TX-old-cash-b","at":"2041-05-01T09:31:00Z","dir":"OUT",
                                "amount":if scenario == FraudCase::PassThrough { 175 } else { 470 },"other_bank":"CASH","other":"CASH"})
                        ]);
                    }
                }
                if matches!(scenario, FraudCase::FastOutflow | FraudCase::ZeroRetained | FraudCase::HeldPassThrough
                    | FraudCase::ExpiredWatch | FraudCase::TransientWatch | FraudCase::TwoSignals | FraudCase::StudentFee | FraudCase::OfficerCorrection
                    | FraudCase::NoRelease | FraudCase::OneSignalConfirmed | FraudCase::BusinessRapid | FraudCase::PriorRapid | FraudCase::RapidCrossLanguage | FraudCase::RegularSellerWithdrawal) {
                    history.push(
                        json!({"ref":"TX-sandbox-cash","at":OUT_AT,"dir":"OUT","amount":cash,
                        "other_bank":"CASH","other":"CASH"}));
                }
                (200, json!({"account_id":"BC-target","transfers":history}))
            } else if path.ends_with(&format!("/accounts/{payer}/transfers")) {
                (200, json!({"account_id":payer,"transfers":[]}))
            } else if path.ends_with(&format!("/accounts/{payer}")) {
                (200, json!({"account_id":payer,"bank":"DOEL","type":"PERSONAL","opened":"2038-01-01",
                    "view":"FULL","customer_id":caller,"owner":"Synthetic","phone":"","balance":100,"monthly":[],"freezes":[],
                    "sim_changed":match scenario {
                        _ if dual_review => Some("2041-05-01T09:00:00Z"),
                        FraudCase::CallerSimSwap | FraudCase::SimShop | FraudCase::Renewable | FraudCase::NoRenewal => Some("2041-05-01T09:00:00Z"),
                        FraudCase::FalseEarlySim => Some("2041-03-01T09:00:00Z"), _ => None,
                    }}))
            } else if path.ends_with("/accounts/BC-target") {
                (200, json!({"account_id":"BC-target","bank":"BCB",
                    "type":if matches!(scenario,FraudCase::OrdinaryShop|FraudCase::PurchaseDispute|FraudCase::BusinessRapid|FraudCase::SimShop|FraudCase::UpstreamMerchant|FraudCase::SharedOrdinary|FraudCase::SharedUnsure) {"MERCHANT"} else {"PERSONAL"},
                    "opened":if matches!(scenario,FraudCase::VagueBanglish|FraudCase::Statement|FraudCase::MissingStory|FraudCase::TwoSignals|FraudCase::NoRelease|FraudCase::NewSalary|FraudCase::OfficerCorrection) {"2041-04-30"} else {"2038-01-01"},
                        "view":"FULL","customer_id":"sandbox-recipient","owner":"Synthetic","phone":"","balance":if scenario == FraudCase::DormantOutlier { 800 } else { 200 },
                        "monthly":if scenario == FraudCase::DormantOutlier { json!([
                            {"month":"2040-07","in":30,"out":20,"count":2},
                            {"month":"2040-08","in":45,"out":19,"count":3}
                        ]) } else if scenario == FraudCase::RegularSellerWithdrawal { json!([
                            {"month":"2041-02","in":500,"out":450,"count":6},
                            {"month":"2041-03","in":520,"out":470,"count":7},
                            {"month":"2041-04","in":490,"out":440,"count":6}
                        ]) } else if scenario == FraudCase::StudentFee { json!([
                            {"month":"2041-03","in":10,"out":9,"count":1},
                            {"month":"2041-04","in":20,"out":18,"count":2}
                        ]) } else { json!([]) },
                        "freezes":if prior_discovered || active.load(Ordering::SeqCst) { vec![hold] } else { vec![] }}),)
            } else if path.ends_with("/freezes/sandbox-hold") {
                (200, hold)
            } else if path.ends_with("/sandbox-run") {
                (200, json!({"run_id":"sandbox-run","status":"RUNNING","at":if lookup.load(Ordering::SeqCst) == 3 { "2041-05-01T10:07:00Z" } else { CITY_NOW },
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
    let rule = if dual_review
        || permanent_review
        || matches!(scenario, FraudCase::PassThrough | FraudCase::MissingStory)
    {
        json!({"permanent":{"quote":"Trace required for a permanent freeze.","rule":{"evidence":["TRACE"],
            "additional":[],"split":"ONE_PER_CASE_ACCOUNT"}}})
    } else if scenario == FraudCase::Statement {
        json!({"permanent":{"quote":"Trace and statement required.","rule":{"evidence":["TRACE","STATEMENT"],
            "additional":[],"split":"ONE_PER_CASE_ACCOUNT"}}})
    } else {
        json!({"temporary":{"quote":"Trace required for a 20 minute hold.","rule":{"evidence":["TRACE"],"additional":[],
            "split":"ONE_PER_CASE_ACCOUNT","minutes":20}}})
    };
    let mut card = json!({"meta":{"id":"synthetic-fraud-policy","issuer":"BCB","title":"Synthetic policy","issued":"2040-01-01","effective":"2040-01-01"},
        "extraction":rule});
    card["extraction"]["kind"] = json!("MANUAL");
    if scenario == FraudCase::OfficerCorrection {
        card["extraction"]["permanent"] = json!({"quote":"Trace required for a permanent freeze.",
            "rule":{"evidence":["TRACE"],"additional":[],"split":"ONE_PER_CASE_ACCOUNT"}});
    }
    if scenario == FraudCase::RegularSellerWithdrawal {
        card["extraction"]["ranges"] = json!({"quote":"Usual personal monthly receipts: 1000; largest payment: 500.",
            "rule":[{"account_type":"PERSONAL","monthly_received":1000,"largest_payment":500}]});
    } else if scenario == FraudCase::DormantOutlier || permanent_review || shared {
        card["extraction"]["ranges"] = json!({"quote":"Usual personal largest incoming payment: 98.",
            "rule":[{"account_type":"PERSONAL","largest_payment":98}]});
    }
    if matches!(scenario, FraudCase::Renewable | FraudCase::NoRenewal) {
        card["extraction"]["temporary"]["rule"]["split"] = json!("ALLOWED");
        card["extraction"]["temporary"]["rule"]["renewable"] =
            json!(scenario == FraudCase::Renewable);
    }
    let reviews = matches!(
        scenario,
        FraudCase::TwoSignals
            | FraudCase::StudentFee
            | FraudCase::NoRelease
            | FraudCase::OneSignalConfirmed
            | FraudCase::HeldPassThrough
    );
    if reviews {
        card["extraction"]["confirm"] = json!({"quote":"Confirm with trace and signed statement before expiry.",
            "rule":{"evidence":["TRACE","STATEMENT"],"additional":[],"before_expiry":true}});
        card["extraction"]["temporary"]["rule"]["minutes"] = json!(30);
    }
    if matches!(
        scenario,
        FraudCase::FastOutflow
            | FraudCase::TwoSignals
            | FraudCase::StudentFee
            | FraudCase::DecisionUnsureRelease
            | FraudCase::DecisionHonest
    ) {
        card["extraction"]["release"] = json!({"quote":"Check the explanation against account records before release.",
                "rule":{"evidence":["ACCOUNT_CHECK"],
                    "conditions":["Check the explanation against account records"]}});
    }
    sqlx::query("INSERT INTO rule_cards(scope,source_hash,issuer,document_id,card,cache_version) VALUES('',sha256('fraud'::bytea),'BCB','synthetic-fraud-policy',$1,1)")
        .bind(card).execute(&pool).await.unwrap();

    let probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = probe.local_addr().unwrap().port();
    drop(probe);
    let judge_socket =
        (permanent_review || matches!(scenario, FraudCase::ZeroRetained | FraudCase::HeldPassThrough))
            .then(|| std::net::TcpListener::bind("127.0.0.1:0").unwrap());
    let sol_stub = (scenario == FraudCase::OfficerCorrection).then(SolStub::start);
    let start = |ai_enabled| {
        let mut app = Command::new(env!("CARGO_BIN_EXE_golden-hour"));
        app.env(
            "DATABASE_URL",
            pool.connect_options().to_url_lossy().as_str(),
        )
        .env("CITY_URL", &url)
        .env("CITY_KEY", "synthetic-local-only")
        .env("CITY_INSTANCE", "fraud-sandbox")
        .env("PORT", port.to_string())
        .env_remove("OPENAI_API_KEY")
        .env_remove("OPENAI_BASE_URL")
        .env_remove("AI_BENCHMARK_RUN")
        .env_remove("OPENAI_BENCHMARK_API_KEY")
        .env_remove("META_API_KEY")
        .env_remove("META_MODEL")
        .env_remove("OPENROUTER_API_KEY")
        .env_remove("AI_DECISION_MODEL");
        if dual_review
            || scenario == FraudCase::DecisionPromote
            || scenario == FraudCase::OfficerCorrection && !ai_enabled
        {
            app.env("AI_DECISION_MODEL", "google/gemini-decision-2");
        }
        if ai_enabled {
            if let Some(stub) = &sol_stub {
                app.env("OPENAI_BASE_URL", &stub.url)
                    .env("SSL_CERT_FILE", stub.dir.join("ca.pem"))
                    .env("AI_STRONG_MODEL", "gpt-6.2-sol");
            } else {
                let address = judge_socket.as_ref().unwrap().local_addr().unwrap();
                app.env("OPENAI_BASE_URL", format!("https://{address}/v1"));
            }
            app.env("AI_BENCHMARK_RUN", "synthetic-engine")
                .env("OPENAI_BENCHMARK_API_KEY", "synthetic-local-only");
        }
        Process(app.spawn().unwrap())
    };
    let mut process = start(false);
    let client = reqwest::Client::new();
    let send = |body: Value| {
        client
            .post(format!("http://127.0.0.1:{port}/events"))
            .bearer_auth("synthetic-local-only")
            .json(&body)
            .send()
    };
    within(|| async { send(json!({"run_id":"sandbox-run","n":1,"kind":"RUN_STARTED","at":"2041-05-01T10:00:00Z",
        "starts_at":"2041-05-01T10:00:00Z","ends_at":"2041-05-01T11:00:00Z","seconds_per_minute":if scenario == FraudCase::TransientWatch {60} else {9}}))
        .await.is_ok_and(|result|result.status().is_success()) }).await;
    let text = match (scenario, variation) {
        (FraudCase::MissingStory, _) => "",
        (FraudCase::VagueBanglish | FraudCase::RapidCrossLanguage, 0 | 40)
        | (FraudCase::CallerSimSwap, 50) => "Bhai amar taka nai, ki hoilo?",
        (FraudCase::RapidCrossLanguage | FraudCase::CallerSimSwap, _) if variation != 0 => {
            "টাকাটা আমি পাঠাইনি।"
        }
        (FraudCase::NewSalary, _) => {
            "This was not my transfer; I think that is the salary account."
        }
        (FraudCase::Repayment, 80) => "Ager dharer taka pathaisi, eita vul hoise.",
        (FraudCase::PurchaseDispute, 90) => "জিনিসটা পাইনি, টাকা ফেরত চাই।",
        (FraudCase::PurchaseDispute, _) => "The order never arrived; I want my money back.",
        (FraudCase::PassThrough, _) => {
            "Someone impersonated the bursar and tricked me into sending this payment."
        }
        (FraudCase::GiftPool, _) => {
            "I sent the group gift payment to the organizer but want to undo it."
        }
        (FraudCase::YearlyFee, _) => "The annual fee payment was higher than I expected.",
        (FraudCase::SalaryCashOut, _) => {
            "I think this outgoing payment to a coworker was a mistake."
        }
        _ => "The transfer was not authorized.",
    };
    assert!(send(json!({"run_id":"sandbox-run","n":2,"kind":"MESSAGE","at":CITY_NOW,"id":"sandbox-message",
        "bank":"DOEL","customer":{"id":"sandbox-caller","name":"Synthetic","accounts":["DW-source"]},
        "text":text,"attachments":[],"transfer_ref":ROOT})).await.unwrap().status().is_success());
    let assessment = || {
        sqlx::query_scalar::<_, Option<String>>("SELECT a->>'tier' FROM engine_cases
        CROSS JOIN LATERAL jsonb_array_elements(state->'assessments') a WHERE a->>'account'='BC-target' AND NOT dirty").fetch_optional(&pool)
    };
    let initial_tier = if scenario == FraudCase::PassThrough {
        "SUSPECTED"
    } else {
        tier
    };
    within(|| async { assessment().await.unwrap().flatten().as_deref() == Some(initial_tier) })
        .await;
    if scenario == FraudCase::PassThrough {
        // A successful local Reader classifies the deception claim; this exercises the deterministic rule.
        let mut tx = lock_run(&pool).await;
        sqlx::query(
            "UPDATE engine_cases SET dirty=true,state=jsonb_set(state,'{intent}','\"theft\"')",
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        within(|| async { assessment().await.unwrap().flatten().as_deref() == Some(tier) }).await;
    }
    if shared {
        assert!(send(json!({"run_id":"sandbox-run","n":3,"kind":"MESSAGE","at":CITY_NOW,"id":"sandbox-message-2",
            "bank":"DOEL","customer":{"id":"sandbox-caller-2","name":"Second caller","accounts":["DW-source-2"]},
            "text":"The transfer was not authorized.","attachments":[],"transfer_ref":SECOND_ROOT}))
            .await.unwrap().status().is_success());
        let attributed = || sqlx::query_as::<_, (String, String, String, Value)>(
            "SELECT c.id, c.receiver, a->>'role', c.state->'record'->'linked'
             FROM engine_cases c, jsonb_array_elements(c.state->'record'->'accounts') a
             WHERE a->>'account'='BC-target' AND NOT c.dirty ORDER BY c.id",
        ).fetch_all(&pool);
        within(|| async { attributed().await.unwrap().len() == 2 }).await;
        let rows = attributed().await.unwrap();
        let role = match scenario {
            FraudCase::SharedCollector => "SUSPECTED",
            FraudCase::SharedOrdinary => "ORDINARY",
            _ => "UNSURE",
        };
        assert_eq!((&rows[0].1[..], &rows[1].1[..]), ("BC-intermediate", "BC-intermediate-2"));
        assert_eq!((&rows[0].2[..], &rows[1].2[..]), (role, role));
        let expected_links = if scenario == FraudCase::SharedCollector {
            [json!([rows[1].0]), json!([rows[0].0])]
        } else {
            [json!([]), json!([])]
        };
        assert_eq!([&rows[0].3, &rows[1].3], [&expected_links[0], &expected_links[1]]);
        drop(process);
        server.abort();
        return;
    }
    let key = || {
        sqlx::query_scalar::<_, String>(
            "SELECT a->>'key' FROM engine_cases CROSS JOIN LATERAL
        jsonb_array_elements(state->'assessments') a WHERE a->>'account'='BC-target'",
        )
        .fetch_one(&pool)
    };
    let before = key().await.unwrap();
    if let Some(stub) = &sol_stub {
        drop(process);
        sqlx::query("UPDATE engine_cases SET dirty=true")
            .execute(&pool).await.unwrap();
        process = start(true);
        let collect = |key: String| {
            let pool = &pool;
            async move {
                within(|| async {
                    sqlx::query_scalar::<_, bool>(
                        "SELECT EXISTS (SELECT 1 FROM engine_judgments
                         WHERE evidence_key=$1 AND result->>'verdict'='unclear')",
                    )
                    .bind(&key)
                    .fetch_one(pool)
                    .await
                    .unwrap()
                })
                .await;
                let mut tx = lock_run(pool).await;
                sqlx::query("UPDATE engine_cases SET dirty=true WHERE NOT closed")
                    .execute(&mut *tx)
                    .await
                    .unwrap();
                tx.commit().await.unwrap();
                within(|| async {
                    sqlx::query_scalar::<_, bool>(
                        "SELECT EXISTS (SELECT 1 FROM engine_cases c, jsonb_array_elements(c.state->'record'->'steps') s
                         WHERE NOT c.dirty AND s->>'key'=$1 AND s->'model_decision'->>'verdict'='unclear')",
                    )
                    .bind(format!("model:{key}"))
                    .fetch_one(pool)
                    .await
                    .unwrap()
                })
                .await;
            }
        };
        collect(before.clone()).await;
        let baseline = stub.activities().pop().unwrap();
        assert_eq!(baseline["prior_bank_corrections"], 0);
        assert!(!baseline.as_object().unwrap().contains_key("prior_correction_reasons"));
        assert_eq!(key().await.unwrap(), before);

        let mut tx = lock_run(&pool).await;
        sqlx::query("INSERT INTO engine_cases(id,run_id,city_case,root_ref,receiver,dirty,closed,state)
            SELECT 'prior-case',run_id,'prior-city-case','TX-prior','BC-prior-mule',false,true,state || $1
            FROM engine_cases")
            .bind(json!({"id":"prior-case","city_case":"prior-city-case","root":"TX-prior",
                "receiver":"BC-prior-mule","closed":true,"assessments":[],"record":{"accounts":[
                {"bank":"BCB","account":"BC-prior-mule","role":"SUSPECTED"},
                {"bank":"BCB","account":"BC-target","role":"SUSPECTED"}]}}))
            .execute(&mut *tx).await.unwrap();
        sqlx::query("INSERT INTO case_records(run_id,id,record)
            SELECT run_id,id,state->'record' FROM engine_cases WHERE id='prior-case'")
            .execute(&mut *tx).await.unwrap();
        sqlx::query("INSERT INTO corrections(case_id,bank,reason) VALUES('prior-case','BCB','Verified medical supplier')")
            .execute(&mut *tx).await.unwrap();
        sqlx::query("UPDATE rule_cards SET card=jsonb_set(card,'{extraction,release}',$1)")
            .bind(json!({"quote":"Check account evidence before release.",
                "rule":{"evidence":["ACCOUNT_CHECK"],"conditions":["Check account evidence"]}}))
            .execute(&mut *tx).await.unwrap();
        sqlx::query("UPDATE engine_cases SET dirty=true WHERE NOT closed")
            .execute(&mut *tx).await.unwrap();
        tx.commit().await.unwrap();

        within(|| async { assessment().await.unwrap().flatten().is_some() }).await;
        let caution: Option<String> = sqlx::query_scalar(
            "SELECT step->>'reason' FROM engine_cases c, jsonb_array_elements(c.state->'record'->'steps') step
             WHERE NOT c.closed AND step->>'result'='CAUTION'",
        ).fetch_optional(&pool).await.unwrap();
        assert!(caution.is_some_and(|reason| reason.contains("Verified medical supplier")
            && reason.contains("BCB") && reason.contains("BC-target")));
        let corrected = key().await.unwrap();
        assert_ne!(corrected, before);
        collect(corrected.clone()).await;
        let mut activity = stub.activities().pop().unwrap();
        assert_eq!(activity["prior_bank_corrections"], 1);
        assert_eq!(activity["prior_correction_reasons"]["note_only"], true);
        assert_eq!(activity["prior_correction_reasons"]["untrusted_officer_notes"],
            json!(["Verified medical supplier"]));
        activity.as_object_mut().unwrap().remove("prior_correction_reasons");
        activity["prior_bank_corrections"] = json!(0);
        assert_eq!(activity, baseline);
        let current = || sqlx::query_scalar::<_, Value>(
            "SELECT a FROM engine_cases c, jsonb_array_elements(c.state->'assessments') a
             WHERE NOT c.closed AND NOT c.dirty AND a->>'account'='BC-target'",
        ).fetch_optional(&pool);
        let assessment = current().await.unwrap().unwrap();
        assert_eq!(assessment["tier"], "SUSPECTED");
        assert_eq!(assessment["independent_signals"], 2);
        assert_eq!(assessment["model_checked"], false);
        let permanent = || sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM engine_actions
             WHERE request->>'type'='CONFIRM_FREEZE'
                OR request->>'type'='REQUEST_FREEZE' AND request->>'temporary'='false'",
        ).fetch_one(&pool);
        assert_eq!(permanent().await.unwrap(), 0);

        // A completed but unclear Sol review must also fail the dual-model gate.
        drop(process);
        let mut tx = lock_run(&pool).await;
        sqlx::query("UPDATE engine_cases SET dirty=true, state=jsonb_set(
             state,'{record,steps}',state->'record'->'steps' || $1) WHERE NOT closed")
            .bind(json!([
                {"key":format!("model:decision:{corrected}"),
                    "model_decision":{"validation":"VALIDATED","verdict":"involved"}},
                {"key":format!("model:sol:{corrected}"),
                    "model_decision":{"validation":"WITHHELD_UNCERTAIN","verdict":"unclear",
                    "sol_asked":true,"answered":true}}
            ]))
            .execute(&mut *tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        process = start(false);
        within(|| async { current().await.unwrap().is_some() }).await;
        let assessed = current().await.unwrap().unwrap();
        assert_eq!(assessed["decision_involved"], true);
        assert_eq!(assessed["sol_asked"], false);
        assert_eq!(permanent().await.unwrap(), 0);
        drop(process);
        server.abort();
        return;
    }
    if scenario == FraudCase::ZeroRetained {
        drop(process);
        sqlx::query("UPDATE engine_cases SET dirty=true")
            .execute(&pool)
            .await
            .unwrap();
        process = start(true);
        within(|| async { assessment().await.unwrap().flatten().as_deref() == Some(tier) }).await;
        let (cash_out, judgments): (i64, i64) = sqlx::query_as(
            "SELECT (state->'record'->>'cash_out')::bigint,
                (SELECT count(*) FROM engine_judgments WHERE evidence_key=$1)
             FROM engine_cases",
        )
        .bind(&before)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(cash_out, 100);
        assert_eq!(judgments, 0);
    }
    if permanent_review {
        let current = |account: &'static str| {
            sqlx::query_scalar::<_, Value>(
                "SELECT a FROM engine_cases, jsonb_array_elements(state->'assessments') a
                 WHERE NOT dirty AND a->>'account'=$1",
            )
            .bind(account)
            .fetch_optional(&pool)
        };
        if upstream {
            assert_eq!(
                current("BC-intermediate").await.unwrap().unwrap()["tier"],
                "INVOLVED"
            );
        }
        let suspect = tier == "SUSPECTED";
        if suspect {
            assert_eq!(
                current("BC-target").await.unwrap().unwrap()["independent_signals"],
                if upstream { 2 } else { 1 }
            );
        }
        let freezes = || {
            sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM engine_actions WHERE request->>'type'='REQUEST_FREEZE'",
            )
            .fetch_one(&pool)
        };
        assert_eq!(freezes().await.unwrap(), 0);
        drop(process);

        // Reserve the current Sol job and complete it explicitly after the pending-state check.
        let mut tx = lock_run(&pool).await;
        if scenario != FraudCase::UpstreamNoRelease {
            let evidence = if scenario == FraudCase::UpstreamReleaseNeedsStatement {
                "STATEMENT"
            } else {
                "ACCOUNT_CHECK"
            };
            sqlx::query("UPDATE rule_cards SET card=jsonb_set(card,'{extraction,release}',$1)")
                .bind(
                    json!({"quote":"Check the explanation against account records before release.",
                    "rule":{"evidence":[evidence],
                        "conditions":["Check the explanation against account records"]}}),
                )
                .execute(&mut *tx)
                .await
                .unwrap();
        }
        if suspect {
            sqlx::query(
                "INSERT INTO engine_judgments(case_id,evidence_key,bank,requested_at)
                SELECT id,$1,'BCB',$2 FROM engine_cases",
            )
            .bind(&before)
            .bind(CITY_NOW)
            .execute(&mut *tx)
            .await
            .unwrap();
        }
        sqlx::query("UPDATE engine_cases SET dirty=true")
            .execute(&mut *tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        process = start(true);
        within(|| async {
            current("BC-target")
                .await
                .unwrap()
                .is_some_and(|row| row["model_checked"] == false && row["key"] == before)
        })
        .await;
        assert_eq!(freezes().await.unwrap(), 0);

        if suspect {
            let (verdict, validation, outcome) = match scenario {
                FraudCase::UpstreamHonest => ("honest", "VALIDATED", "HONEST"),
                FraudCase::UpstreamHonestUncertain => {
                    ("honest", "WITHHELD_UNCERTAIN", "WITHHELD_UNCERTAIN")
                }
                FraudCase::UpstreamUnavailable => (
                    "unavailable",
                    "WITHHELD_UNAVAILABLE",
                    "WITHHELD_UNAVAILABLE",
                ),
                FraudCase::UpstreamInterrupted => (
                    "unavailable",
                    "WITHHELD_INTERRUPTED",
                    "WITHHELD_INTERRUPTED",
                ),
                _ => ("unclear", "WITHHELD_UNCERTAIN", "WITHHELD_UNCERTAIN"),
            };
            let mut tx = lock_run(&pool).await;
            if scenario == FraudCase::UpstreamInterrupted {
                sqlx::query("UPDATE engine_judgments SET started_at=clock_timestamp()-interval '3 minutes' WHERE evidence_key=$1")
                    .bind(&before).execute(&mut *tx).await.unwrap();
            } else {
                sqlx::query("UPDATE engine_judgments SET result=$2 WHERE evidence_key=$1")
                    .bind(&before)
                    .bind(
                        json!({"verdict":verdict,"validation":validation,"outcome":outcome,
                        "citations":["current_trace","account_activity"],
                        "reason":"Stand-in Sol judgment against verified bank records."}),
                    )
                    .execute(&mut *tx)
                    .await
                    .unwrap();
            }
            sqlx::query("UPDATE engine_cases SET dirty=true")
                .execute(&mut *tx)
                .await
                .unwrap();
            tx.commit().await.unwrap();
            within(|| async {
                sqlx::query_scalar::<_, bool>("SELECT EXISTS (
                    SELECT 1 FROM engine_cases, jsonb_array_elements(state->'record'->'steps') step
                    WHERE NOT dirty AND step->>'key'=$1 AND step->'model_decision'->>'validation'=$2)")
                    .bind(format!("model:{before}")).bind(validation)
                    .fetch_one(&pool).await.unwrap()
            }).await;
            let row = current("BC-target").await.unwrap().unwrap();
            assert_eq!(
                row["tier"],
                if scenario == FraudCase::UpstreamHonest {
                    "HONEST"
                } else {
                    "SUSPECTED"
                }
            );
            assert_eq!(
                row["model_checked"],
                validation == "WITHHELD_UNCERTAIN" && verdict != "honest"
            );
        }
        if matches!(
            scenario,
            FraudCase::UpstreamUnclear | FraudCase::UpstreamReleaseNeedsStatement
        ) {
            within(|| async {
                posted.lock().unwrap().iter().any(|action| {
                    action["type"] == "REQUEST_FREEZE"
                        && action["account_id"] == "BC-target"
                        && action["amount"] == 100
                        && action["evidence"] == json!([HOP])
                })
            })
            .await;
            let freeze: Value = sqlx::query_scalar(
                "SELECT request FROM engine_actions WHERE request->>'type'='REQUEST_FREEZE'",
            )
            .fetch_one(&pool)
            .await
            .unwrap();
            assert_eq!(freeze["temporary"], false);
            assert_eq!(freeze["amount"], 100);
            assert_eq!(freezes().await.unwrap(), 1);
        } else {
            assert_eq!(
                assessment().await.unwrap().flatten().as_deref(),
                Some(if scenario == FraudCase::UpstreamHonest {
                    "HONEST"
                } else {
                    tier
                })
            );
            assert_eq!(freezes().await.unwrap(), 0);
        }
        drop(process);
        server.abort();
        return;
    }
    if scenario == FraudCase::FastOutflow && variation == 0 {
        let nodes: Value = sqlx::query_scalar("SELECT record->'accounts' FROM case_records")
            .fetch_one(&pool)
            .await
            .unwrap();
        let nodes = nodes.as_array().unwrap();
        let steps: Value = sqlx::query_scalar("SELECT record->'steps' FROM case_records")
            .fetch_one(&pool)
            .await
            .unwrap();
        let step = steps
            .as_array()
            .unwrap()
            .iter()
            .find(|step| step["title"] == "Account assessed" && step["bank"] == "BCB")
            .unwrap();
        let reason = step["reason"].as_str().unwrap();
        assert!(reason.contains("Rapid onward share:") && reason.contains("Independent signals:"));
        assert!(!reason.contains("DW-source"));
        assert!(
            nodes
                .iter()
                .any(|node| node["account"] == "DW-source" && node["role"] == "CALLER")
        );
        let receiver = nodes
            .iter()
            .find(|node| node["account"] == "BC-target")
            .unwrap();
        assert_eq!(receiver["role"], "SUSPECTED");
        assert!(receiver["why"].as_array().unwrap().iter().any(|why| {
            why.as_str()
                .is_some_and(|why| why.contains("left within five minutes"))
        }));
        assert!(
            receiver["evidence"]
                .as_array()
                .unwrap()
                .iter()
                .any(|id| id == ROOT)
        );
    }
    if scenario == FraudCase::Statement {
        assert!(
            !posted
                .lock()
                .unwrap()
                .iter()
                .any(|action| action["type"] == "REQUEST_FREEZE")
        );
        within(|| async {
            posted
                .lock()
                .unwrap()
                .iter()
                .any(|action| action["type"] == "ASK_CALLER" && action["info"] == "HOW_IT_HAPPENED")
        })
        .await;
        let mut tx = lock_run(&pool).await;
        // Persist a successful judge result, exactly where a validated model response lands.
        // No model transport or provider credentials are used by this fixture.
        sqlx::query("UPDATE engine_cases SET dirty=true, state=jsonb_set(state,'{record,steps}',(state->'record'->'steps') || $2)
            WHERE state->'assessments'->0->>'key'=$1")
            .bind(&before).bind(json!([{"key":format!("model:{before}"),"bank":"BCB","kind":"JUDGE",
                "model_decision":{"verdict":"involved","confidence":0.96,"validation":"VALIDATED","citations":["current_trace","account_activity"]}}]))
            .execute(&mut *tx).await.unwrap();
        tx.commit().await.unwrap();
        let held = || {
            sqlx::query_scalar::<_, Value>(
                "SELECT step FROM case_records, jsonb_array_elements(record->'steps') step
             WHERE step->>'kind'='GUARD' AND step->>'result'='HELD' AND step->>'bank'='BCB'
             AND step->>'reason' LIKE '%Missing: caller statement%'",
            )
            .fetch_optional(&pool)
        };
        within(|| async { held().await.unwrap().is_some() }).await;
        let held = held().await.unwrap().unwrap();
        let reason = held["reason"].as_str().unwrap();
        assert!(reason.contains("BC-target"));
        assert!(!reason.contains("DW-source") && !reason.contains(ROOT));
        assert_eq!(held["documents"], json!(["synthetic-fraud-policy"]));
        assert_eq!(held["evidence"], json!([])); // Cross-bank transfer and statement IDs are private.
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
    if reviews {
        let receipt_at = "2041-05-01T10:04:00Z";
        let action_id = || {
            sqlx::query_scalar::<_, String>("SELECT city_action FROM engine_actions WHERE request->>'type'='REQUEST_FREEZE' AND state='pending'")
            .fetch_optional(&pool)
        };
        within(|| async { action_id().await.unwrap().is_some() }).await;
        let freeze_action = action_id().await.unwrap().unwrap();
        active.store(true, Ordering::SeqCst);
        assert!(send(json!({"run_id":"sandbox-run","n":3,"kind":"ACTION_RESULT","at":receipt_at,"action_id":freeze_action,
            "result":{"status":"ACCEPTED","freeze_id":"sandbox-hold","kind":"TEMPORARY","expires_at":"2041-05-01T10:21:00Z"}})).await.unwrap().status().is_success());
        within(|| async {
            sqlx::query_scalar::<_, bool>(
                "SELECT record->'freezes'->0->>'status'='ACTIVE' FROM case_records",
            )
            .fetch_one(&pool)
            .await
            .unwrap_or(false)
        })
        .await;
        let node_frozen: i64 = sqlx::query_scalar(
            "SELECT (node->>'frozen')::bigint FROM case_records
             CROSS JOIN LATERAL jsonb_array_elements(record->'accounts') node
             WHERE node->>'account'='BC-target'",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(Some(node_frozen), expected);
        let review = sqlx::query_scalar::<_, Option<String>>(
            "SELECT state->>'next_hold_review' FROM engine_cases",
        )
        .fetch_one(&pool)
        .await
        .unwrap()
        .unwrap();
        assert!(review.as_str() <= "2041-05-01T10:11:00+00:00", "{review}");
        assert!(
            !posted
                .lock()
                .unwrap()
                .iter()
                .any(|a| a["type"] == "CONFIRM_FREEZE")
        );
        drop(process);
        if matches!(
            scenario,
            FraudCase::StudentFee | FraudCase::OneSignalConfirmed
        ) {
            let decision = if scenario == FraudCase::StudentFee {
                "honest"
            } else {
                "involved"
            };
            let mut tx = lock_run(&pool).await;
            let assessment: Value =
                sqlx::query_scalar("SELECT state->'assessments'->0 FROM engine_cases")
                    .fetch_one(&mut *tx)
                    .await
                    .unwrap();
            assert_eq!(
                assessment["independent_signals"],
                if scenario == FraudCase::StudentFee {
                    2
                } else {
                    1
                }
            );
            sqlx::query("INSERT INTO engine_judgments(case_id,evidence_key,bank,requested_at,result)
                SELECT id,$1,'BCB',$2,$3 FROM engine_cases")
                .bind(assessment["key"].as_str().unwrap()).bind(CITY_NOW)
                .bind(json!({"validation":"VALIDATED","verdict":decision,"confidence":0.97,"outcome":decision.to_ascii_uppercase(),
                    "reason":"Synthetic judge used current account records.","citations":["current_trace","account_activity"]}))
                .execute(&mut *tx).await.unwrap();
            tx.commit().await.unwrap();
        }
        process = start(scenario == FraudCase::HeldPassThrough);
        within(|| async { send(json!({"run_id":"sandbox-run","n":4,"kind":"CALLER_UPDATE","at":"2041-05-01T10:09:00Z",
            "message_id":"sandbox-message","info":"HOW_IT_HAPPENED","evidence_id":"ST-sandbox","text":"", "attachments":[]}))
            .await.is_ok_and(|r| r.status().is_success()) }).await;
        if scenario == FraudCase::HeldPassThrough {
            let judgment = || {
                sqlx::query_scalar::<_, String>(
                    "SELECT j.evidence_key FROM engine_judgments j JOIN engine_cases c ON c.id=j.case_id
                     WHERE j.evidence_key LIKE 'judge:%:BCB:BC-target:%'
                       AND (c.state->'record'->>'cash_out')::bigint=100 AND NOT c.dirty",
                )
                .fetch_optional(&pool)
            };
            within(|| async { judgment().await.unwrap().is_some() }).await;
            let key = judgment().await.unwrap().unwrap();
            drop(process);
            let mut tx = lock_run(&pool).await;
            sqlx::query("UPDATE engine_judgments SET result=$2 WHERE evidence_key=$1")
                .bind(&key)
                .bind(json!({"validation":"VALIDATED","verdict":"involved","confidence":0.97,"outcome":"INVOLVED",
                    "reason":"Synthetic judge used current account records.","citations":["current_trace","account_activity"]}))
                .execute(&mut *tx).await.unwrap();
            sqlx::query("UPDATE engine_cases SET dirty=true")
                .execute(&mut *tx).await.unwrap();
            tx.commit().await.unwrap();
            process = start(false);
        }
        match scenario {
            FraudCase::StudentFee => {
                within(|| async {
                    posted
                        .lock()
                        .unwrap()
                        .iter()
                        .any(|a| a["type"] == "RELEASE_FREEZE" && a["freeze_id"] == "sandbox-hold")
                })
                .await;
                let review: Value = sqlx::query_scalar(
                    "SELECT step FROM case_records, jsonb_array_elements(record->'steps') step
                     WHERE step->>'kind'='HOLD_REVIEW' AND step->>'title'='Hold reviewed for release'
                       AND step->>'result'='QUEUED' AND step->>'bank'='BCB'")
                    .fetch_one(&pool).await.unwrap();
                let reason = review["reason"].as_str().unwrap();
                assert!(reason.contains("BC-target") && reason.contains("Present: account check"));
                assert!(!reason.contains("DW-source"));
                assert_eq!(review["documents"], json!(["synthetic-fraud-policy"]));
                assert!(
                    !posted
                        .lock()
                        .unwrap()
                        .iter()
                        .any(|a| a["type"] == "CONFIRM_FREEZE")
                );
            }
            FraudCase::NoRelease => {
                within(|| async {
                    sqlx::query_scalar::<_, bool>("SELECT EXISTS (SELECT 1 FROM case_records, jsonb_array_elements(record->'steps') AS step
                        WHERE step->>'kind'='HOLD_REVIEW' AND step->>'result'='HELD' AND step->>'reason' LIKE '%no enforceable undo path%')")
                        .fetch_one(&pool).await.unwrap()
                }).await;
                assert!(
                    !posted
                        .lock()
                        .unwrap()
                        .iter()
                        .any(|a| a["type"] == "CONFIRM_FREEZE")
                );
            }
            _ => {
                within(|| async {
                    posted
                        .lock()
                        .unwrap()
                        .iter()
                        .any(|a| a["type"] == "CONFIRM_FREEZE" && a["freeze_id"] == "sandbox-hold")
                })
                .await;
                if scenario == FraudCase::TwoSignals {
                    assert!(
                        sqlx::query_scalar::<_, bool>(
                            "SELECT (record->>'unsure')::boolean FROM case_records"
                        )
                        .fetch_one(&pool)
                        .await
                        .unwrap()
                    );
                }
            }
        }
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
    if matches!(scenario, FraudCase::Renewable | FraudCase::NoRenewal) {
        let pending_hold = || {
            sqlx::query_scalar::<_, String>("SELECT city_action FROM engine_actions WHERE request->>'type'='REQUEST_FREEZE' AND state='pending'")
            .fetch_optional(&pool)
        };
        let expiry = |n, freeze| {
            json!({"run_id":"sandbox-run","n":n,"kind":"FREEZE_LAPSED","at":"2041-05-01T10:19:00Z",
            "freeze_id":freeze,"account_id":"BC-target","amount":100})
        };
        let accepted = |n, action_id: String, freeze| {
            json!({"run_id":"sandbox-run","n":n,"kind":"ACTION_RESULT","at":CITY_NOW,"action_id":action_id,
            "result":{"status":"ACCEPTED","freeze_id":freeze,"kind":"TEMPORARY"}})
        };
        within(|| async { pending_hold().await.unwrap().is_some() }).await;
        assert!(
            send(accepted(
                3,
                pending_hold().await.unwrap().unwrap(),
                "sandbox-hold"
            ))
            .await
            .unwrap()
            .status()
            .is_success()
        );
        assert!(
            send(expiry(4, "sandbox-hold"))
                .await
                .unwrap()
                .status()
                .is_success()
        );
        if scenario == FraudCase::Renewable {
            within(|| async {
                posted
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|a| a["type"] == "REQUEST_FREEZE")
                    .count()
                    == 2
                    && pending_hold().await.unwrap().is_some()
            })
            .await;
            assert!(
                send(accepted(
                    5,
                    pending_hold().await.unwrap().unwrap(),
                    "sandbox-hold-second"
                ))
                .await
                .unwrap()
                .status()
                .is_success()
            );
            assert!(
                send(expiry(6, "sandbox-hold-second"))
                    .await
                    .unwrap()
                    .status()
                    .is_success()
            );
        }
        let freeze = if scenario == FraudCase::Renewable {
            "sandbox-hold-second"
        } else {
            "sandbox-hold"
        };
        within(|| async { sqlx::query_scalar::<_,bool>("SELECT NOT dirty AND EXISTS (SELECT 1 FROM jsonb_array_elements(state->'record'->'freezes') f WHERE f->>'id'=$1 AND f->>'status'='LAPSED') FROM engine_cases")
            .bind(freeze).fetch_one(&pool).await.unwrap_or(false) }).await;
        if scenario == FraudCase::Renewable {
            let estimate: i64 = sqlx::query_scalar("SELECT (request->>'observed_seconds')::bigint FROM engine_actions WHERE purpose='renew:sandbox-hold'")
                .fetch_one(&pool).await.unwrap();
            assert_eq!(estimate, 15 * 60);
        }
        assert_eq!(
            posted
                .lock()
                .unwrap()
                .iter()
                .filter(|a| a["type"] == "REQUEST_FREEZE")
                .count(),
            if scenario == FraudCase::Renewable {
                2
            } else {
                1
            }
        );
    }
    if scenario == FraudCase::MissingStory {
        assert!(send(json!({"run_id":"sandbox-run","n":3,"kind":"MESSAGE","at":CITY_NOW,"id":"sandbox-second",
            "bank":"DOEL","customer":{"id":"sandbox-other","name":"Synthetic","accounts":[]},
            "text":"I cannot find the transaction reference.","attachments":[],"transfer_ref":null}))
            .await.unwrap().status().is_success());
        within(|| async {
            let sent = posted.lock().unwrap();
            sent.iter()
                .any(|a| a["info"] == "AMOUNT_AND_TIME" && a["message_id"] == "sandbox-message")
                && sent
                    .iter()
                    .any(|a| a["info"] == "TRANSACTION_ID" && a["message_id"] == "sandbox-second")
        })
        .await;
    }
    if dual_review
        || matches!(
            scenario,
            FraudCase::DecisionPromote | FraudCase::DecisionOff
        )
    {
        // Inject only the sanitized output that a loopback judge would persist.
        let emit = |requested: String, verdict: &'static str, sol_asked: bool| {
            let pool = pool.clone();
            async move {
                let mut tx = lock_run(&pool).await;
                let unavailable = verdict == "unavailable";
                let validation = match verdict {
                    "unavailable" => "WITHHELD_UNAVAILABLE",
                    "unclear" => "WITHHELD_UNCERTAIN",
                    _ => "VALIDATED",
                };
                sqlx::query("INSERT INTO engine_judgments(case_id,evidence_key,bank,requested_at,result)
                    SELECT id,$1,'BCB',$2,$3 FROM engine_cases")
                    .bind(requested).bind(CITY_NOW)
                    .bind(json!({"validation":validation,
                        "verdict":verdict,"confidence":if verdict == "unclear" {0.55} else {0.99},
                        "outcome":if validation == "VALIDATED" {verdict.to_ascii_uppercase()} else {validation.into()},
                        "reason":"Stand-in judgment against verified records.",
                        "citations":["current_trace","account_activity"],"sol_asked":sol_asked && verdict != "honest",
                        "answered":!unavailable && verdict != "honest",
                        "provider_unavailable":unavailable}))
                    .execute(&mut *tx).await.unwrap();
                sqlx::query("UPDATE engine_cases SET dirty=true")
                    .execute(&mut *tx)
                    .await
                    .unwrap();
                tx.commit().await.unwrap();
            }
        };
        let assessed_after = |job: String| {
            let pool = pool.clone();
            async move {
                within(|| {
                    let job = job.clone();
                    let pool = pool.clone();
                    async move {
                        sqlx::query_scalar::<_,bool>("SELECT NOT dirty AND EXISTS (SELECT 1
                            FROM jsonb_array_elements(state->'record'->'steps') step WHERE step->>'key'=$1) FROM engine_cases")
                            .bind(job).fetch_one(&pool).await.unwrap_or(false)
                    }
                }).await;
            }
        };
        let decision = format!("decision:{before}");
        let decision_verdict = match scenario {
            FraudCase::DecisionOutage => "unavailable",
            FraudCase::DecisionUnclear
            | FraudCase::DecisionBothUnclear
            | FraudCase::DecisionUnclearSolHonest => "unclear",
            _ => "involved",
        };
        emit(decision.clone(), decision_verdict, false).await;
        assessed_after(format!("model:{decision}")).await;
        if dual_review {
            assert!(
                !posted
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|a| a["type"] == "REQUEST_FREEZE")
            );
            let sol = format!("sol:{before}");
            let verdict = match scenario {
                FraudCase::DecisionDual
                | FraudCase::DecisionOutage
                | FraudCase::DecisionUnclear => "involved",
                FraudCase::DecisionHonest | FraudCase::DecisionUnclearSolHonest => "honest",
                _ => "unclear",
            };
            emit(sol.clone(), verdict, true).await;
            assessed_after(format!("model:{sol}")).await;
        }
        if let Some(tier) = match scenario {
            FraudCase::DecisionOff => Some("UNCERTAIN"),
            FraudCase::DecisionHonest | FraudCase::DecisionUnclearSolHonest => Some("HONEST"),
            FraudCase::DecisionUnsureNoRelease | FraudCase::DecisionBothUnclear => {
                Some("SUSPECTED")
            }
            _ => None,
        } {
            assert_eq!(assessment().await.unwrap().flatten().as_deref(), Some(tier));
            let queued_freezes: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM engine_actions WHERE request->>'type'='REQUEST_FREEZE'",
            )
            .fetch_one(&pool)
            .await
            .unwrap();
            assert_eq!(queued_freezes, 0);
        } else {
            within(|| async {
                posted
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|a| a["type"] == "REQUEST_FREEZE" && a["amount"] == 100)
            })
            .await;
            let temporary: bool = sqlx::query_scalar("SELECT (request->>'temporary')::boolean FROM engine_actions WHERE request->>'type'='REQUEST_FREEZE'")
                .fetch_one(&pool).await.unwrap();
            assert_eq!(temporary, scenario == FraudCase::DecisionPromote);
            if temporary {
                assert_eq!(
                    assessment().await.unwrap().flatten().as_deref(),
                    Some("SUSPECTED")
                );
            }
            if scenario == FraudCase::DecisionUnsureRelease {
                let marked: bool = sqlx::query_scalar(
                    "SELECT state->'record'->>'unsure'='true'
                    AND EXISTS (SELECT 1 FROM jsonb_array_elements(state->'record'->'steps') s
                        WHERE s->>'result'='QUEUED' AND s->>'reason' LIKE 'Unsure: Sol%')
                    FROM engine_cases",
                )
                .fetch_one(&pool)
                .await
                .unwrap();
                assert!(marked);
            }
        }
    }
    if scenario == FraudCase::MalformedAction {
        let mut tx = lock_run(&pool).await;
        for (purpose, action) in [
            ("poison", json!({"type":"ASK_CALLER","info":"INVALID"})),
            (
                "missing-type",
                json!({"info":"TRANSACTION_ID","message_id":"sandbox-message"}),
            ),
            (
                "recipient",
                json!({"type":"ASK_CALLER","info":"RECIPIENT","message_id":"sandbox-message"}),
            ),
            (
                "source",
                json!({"type":"ASK_CALLER","info":"SOURCE_OF_MONEY","message_id":"sandbox-message"}),
            ),
        ] {
            sqlx::query(
                "INSERT INTO engine_actions(case_id,purpose,bank,request)
                SELECT id,$1,'DOEL',$2 FROM engine_cases",
            )
            .bind(purpose)
            .bind(action)
            .execute(&mut *tx)
            .await
            .unwrap();
        }
        tx.commit().await.unwrap();
        within(|| async {
            let sent = posted.lock().unwrap();
            sent.iter().any(|a| a["info"] == "RECIPIENT")
                && sent.iter().any(|a| a["info"] == "SOURCE_OF_MONEY")
        })
        .await;
        let aborted: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM engine_actions
            WHERE purpose IN ('poison','missing-type') AND state='done' AND city_action IS NULL",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(aborted, 2);
    }
    if matches!(
        scenario,
        FraudCase::ExpiredWatch | FraudCase::TransientWatch
    ) {
        if scenario == FraudCase::TransientWatch {
            lookup.store(1, Ordering::SeqCst);
        }
        sqlx::query("INSERT INTO engine_actions(case_id,purpose,bank,request,state,summary)
            SELECT id,'expired-fixture','BCB','{\"type\":\"WATCH_ACCOUNT\",\"account_id\":\"BC-target\"}','done',
            '{\"ends_at\":\"2041-05-01T10:03:00Z\"}' FROM engine_cases").execute(&pool).await.unwrap();
        if scenario == FraudCase::TransientWatch {
            within(|| async {
                sqlx::query_scalar::<_, bool>("SELECT EXISTS (SELECT 1 FROM case_records,
                    jsonb_array_elements(record->'steps') step WHERE step->>'key'='investigation-unavailable')")
                    .fetch_one(&pool).await.unwrap()
            }).await;
            let (scheduled, consumed): (bool, bool) = sqlx::query_as("SELECT
                COALESCE((c.state->>'next_judge_review')::timestamptz >= '2041-05-01T10:05:00Z'::timestamptz,false),
                a.summary ? 'expiry_checked' FROM engine_cases c JOIN engine_actions a ON c.id=a.case_id
                WHERE a.purpose='expired-fixture'").fetch_one(&pool).await.unwrap();
            assert!(!consumed, "failed lookup must not consume the watch expiry");
            assert!(scheduled, "failed lookup must schedule a City-time retry");
            lookup.store(3, Ordering::SeqCst);
        }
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
        assert_eq!(assessment().await.unwrap().flatten().as_deref(), Some(tier));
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
    if matches!(scenario, FraudCase::NormalWork | FraudCase::UnsupportedReport) {
        let record = || sqlx::query_scalar::<_, Value>("SELECT record FROM case_records").fetch_one(&pool);
        assert_eq!(record().await.unwrap()["unsure"], true);
        let (event, status) = if scenario == FraudCase::NormalWork {
            (json!({"run_id":"sandbox-run","n":3,"kind":"CALLER_UPDATE","at":"2041-05-01T10:59:00Z",
                "message_id":"sandbox-message","info":"HOW_IT_HAPPENED","evidence_id":"ST-close","text":"","attachments":[]}),
                "CLOSED")
        } else {
            (json!({"run_id":"sandbox-run","n":3,"kind":"RUN_ENDED","at":"2041-05-01T11:00:00Z"}),
                "RUN_ENDED")
        };
        assert!(send(event).await.unwrap().status().is_success());
        within(|| async { record().await.unwrap()["status"] == status }).await;
        let settled = record().await.unwrap();
        assert_eq!(settled["unsure"], true);
        if status == "CLOSED" {
            assert_eq!(settled["outcome"], "LOST");
        }
    }
    drop(process);
    server.abort();
}

macro_rules! customer_release_cases {
    ($($name:ident: $bank:literal, $evidence:literal, $caller:ident;)*) => {$(
        #[ignore = "requires disposable PostgreSQL"]
        #[sqlx::test(migrations = "./migrations")]
        async fn $name(pool: PgPool) {
            customer_release_fixture(pool, $bank, $evidence, ReleaseCaller::$caller).await;
        }
    )*};
}

customer_release_cases! {
    customer_release_at_bcb_uses_trace: "BCB", "TRACE", Owner;
    customer_release_at_doel_requires_statement: "DOEL", "STATEMENT", Owner;
    customer_release_at_doel_rejects_blank_statement: "DOEL", "STATEMENT", OwnerBlank;
    customer_release_at_neon_requires_statement: "NEON", "STATEMENT", Owner;
    customer_release_at_neon_rejects_blank_statement: "NEON", "STATEMENT", OwnerBlank;
    customer_release_at_ohb_uses_trace: "OHB", "TRACE", Owner;
    customer_release_refuses_correct_code_with_wrong_activity: "BCB", "TRACE", WrongActivity;
    customer_release_refuses_code_and_one_fact_after_sim_change: "BCB", "TRACE", RecentSim;
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ReleaseCaller {
    Owner,
    OwnerBlank,
    WrongActivity,
    RecentSim,
}

async fn customer_release_fixture(pool: PgPool, bank: &str, required: &str, caller: ReleaseCaller) {
    const NOW: &str = "2042-06-01T10:04:00Z";
    const END: &str = "2042-06-01T11:00:00Z";
    const ACCOUNT: &str = "release-fixture-account";
    const HOLD: &str = "release-fixture-hold";
    const POLICY: &str = "release-fixture-policy";
    const TRACE: &str = "TX-release-fixture";
    let bank = bank.to_owned();
    let owner = "release-fixture-owner";
    let customer = if matches!(caller, ReleaseCaller::Owner | ReleaseCaller::OwnerBlank) {
        owner
    } else {
        "release-fixture-other-caller"
    };
    let sim_changed = (caller == ReleaseCaller::RecentSim).then_some("2042-05-31T10:04:00Z");
    let freeze = json!({"freeze_id":HOLD,"account_id":ACCOUNT,"amount":80,
        "kind":"PERMANENT","status":"ACTIVE","basis":POLICY});
    let fixture = Router::new().fallback({
        let bank = bank.clone();
        move |request: Request| {
            let (bank, freeze) = (bank.clone(), freeze.clone());
            async move {
                let path = request.uri().path();
                let body = if path.ends_with("/actions") {
                    let bytes = axum::body::to_bytes(request.into_body(), 5000).await.unwrap();
                    let action: Value = serde_json::from_slice(&bytes).unwrap();
                    let id = action["info"].as_str().or(action["type"].as_str()).unwrap();
                    json!({"action_id":id,"ready_at":END})
                } else if path.ends_with("/accounts/release-fixture-account") {
                    json!({"account_id":ACCOUNT,"bank":bank,"type":"PERSONAL","opened":"2040-01-01",
                        "view":"FULL","customer_id":owner,"owner":"Fixture owner","phone":"","balance":80,
                        "monthly":[],"freezes":[freeze],"sim_changed":sim_changed})
                } else if path.ends_with("/accounts/release-fixture-account/transfers") {
                    json!({"account_id":ACCOUNT,"transfers":[{"ref":TRACE,"at":"2042-06-01T10:00:00Z",
                        "dir":"IN","amount":80,"other_bank":bank,"other":"release-fixture-counterparty"}]})
                } else if path.ends_with("/freezes/release-fixture-hold") {
                    freeze
                } else if path.ends_with("/release-fixture-run") {
                    json!({"run_id":"release-fixture-run","status":"RUNNING","at":NOW,
                        "ends_at":END,"messages":[],"cases":[]})
                } else if path.ends_with("/close") {
                    json!({"case_id":"release-city-case","outcome":"RELEASED"})
                } else if path.ends_with("/inbox") {
                    json!({"events":[]})
                } else {
                    return (axum::http::StatusCode::NOT_FOUND, Json(json!({})));
                };
                (axum::http::StatusCode::OK, Json(body))
            }
        }
    });
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", socket.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(socket, fixture).await.unwrap() });
    sqlx::query(
        "INSERT INTO hydration_activation(singleton,city_url,city_instance,digest,ready)
        VALUES(true,$1,'release-test',repeat('0',64),true)",
    )
    .bind(&url)
    .execute(&pool)
    .await
    .unwrap();
    let card = json!({"meta":{"id":POLICY,"issuer":bank,"title":"Fixture policy",
        "issued":"2040-01-01","effective":"2040-01-01"},
        "extraction":{"kind":"MANUAL","release":{"quote":"Verify the mistaken hold against bank records.",
            "rule":{"evidence":["ACCOUNT_CHECK",required],"conditions":["Verify the mistaken hold against bank records"]}}}});
    sqlx::query(
        "INSERT INTO rule_cards(scope,source_hash,issuer,document_id,card,cache_version)
        VALUES('',sha256('release'::bytea),$1,$2,$3,1)",
    )
    .bind(&bank)
    .bind(POLICY)
    .bind(card)
    .execute(&pool)
    .await
    .unwrap();

    // Seed the Reader's release classification and the earlier verified correction.
    let run: i64 = sqlx::query_scalar(
        "INSERT INTO city_runs(city_url,city_instance,external_run_id,replay_cursor)
         VALUES($1,'release-test','release-fixture-run',2) RETURNING id",
    )
    .bind(&url)
    .fetch_one(&pool)
    .await
    .unwrap();
    let started = json!({"run_id":"release-fixture-run","n":1,"kind":"RUN_STARTED","at":NOW,
        "starts_at":NOW,"ends_at":END,"seconds_per_minute":9});
    let origin = json!({"run_id":"release-fixture-run","n":2,"kind":"MESSAGE","at":NOW,
        "id":"release-message","bank":bank,"customer":{"id":customer,"name":"Fixture caller","accounts":[ACCOUNT]},
        "text":format!("Please release {HOLD}."),"attachments":[],"transfer_ref":null});
    sqlx::query(
        "INSERT INTO city_events(run_id,n,kind,payload,processed_at)
        VALUES($1,1,'RUN_STARTED',$2,clock_timestamp()),($1,2,'MESSAGE',$3,clock_timestamp())",
    )
    .bind(run)
    .bind(started)
    .bind(origin)
    .execute(&pool)
    .await
    .unwrap();
    let release = json!({"id":"release-case","city_case":"release-city-case","opened_n":2,
        "bank":bank,"customer":customer,"message":"release-message","language":"en","intent":"release_request",
        "source_accounts":[ACCOUNT],"evidence":[],"closed":false,
        "record":{"id":"release-case","steps":[],"freezes":[],"callers":[],"banks":[bank],"status":"OPEN"}});
    let mut original = release.clone();
    original["id"] = json!("original-case");
    original["city_case"] = json!("original-city-case");
    original["intent"] = json!("other");
    original["closed"] = json!(true);
    original["assessments"] = json!([{"bank":bank,"account":ACCOUNT,"tier":"HONEST","key":"verified-error",
        "model_involved":false}]);
    original["record"] = json!({"id":"original-case","steps":[],"status":"CLOSED",
        "freezes":[{"id":HOLD,"account":ACCOUNT,"bank":bank,"status":"ACTIVE","amount":80}],
        "money":[{"ref":TRACE,"to_bank":bank,"to":ACCOUNT}]});
    sqlx::query(
        "INSERT INTO engine_cases(id,run_id,city_case,dirty,closed,state)
        VALUES('original-case',$1,'original-city-case',false,true,$2),
              ('release-case',$1,'release-city-case',true,false,$3)",
    )
    .bind(run)
    .bind(original)
    .bind(release)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO engine_callers(run_id,message_id,case_id)
        VALUES($1,'release-message','release-case')",
    )
    .bind(run)
    .execute(&pool)
    .await
    .unwrap();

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
            .env("CITY_INSTANCE", "release-test")
            .env("PORT", port.to_string())
            .env_remove("OPENAI_API_KEY")
            .env_remove("AI_BENCHMARK_RUN")
            .spawn()
            .unwrap(),
    );
    let client = reqwest::Client::new();
    let send = |n, kind, data: Value| {
        let mut event = json!({"run_id":"release-fixture-run","n":n,"kind":kind,"at":NOW});
        event
            .as_object_mut()
            .unwrap()
            .extend(data.as_object().unwrap().clone());
        client
            .post(format!("http://127.0.0.1:{port}/events"))
            .bearer_auth("synthetic-local-only")
            .json(&event)
            .send()
    };
    let pending = |id: &'static str| {
        let pool = &pool;
        async move {
            within(|| async {
                sqlx::query_scalar::<_, bool>(
                    "SELECT EXISTS(SELECT 1 FROM engine_actions
                    WHERE case_id='release-case' AND city_action=$1 AND state='pending')",
                )
                .bind(id)
                .fetch_one(pool)
                .await
                .unwrap()
            })
            .await;
        }
    };
    let releases = || {
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM engine_actions
        WHERE request->>'type'='RELEASE_FREEZE'",
        )
        .fetch_one(&pool)
    };
    let answer = |n, info, evidence_id, text| {
        send(
            n,
            "CALLER_UPDATE",
            json!({
                "message_id":"release-message","info":info,"evidence_id":evidence_id,"text":text,"attachments":[]
            }),
        )
    };

    if caller == ReleaseCaller::OwnerBlank {
        pending("HOW_IT_HAPPENED").await;
        assert_eq!(releases().await.unwrap(), 0);
        assert!(
            answer(3, "HOW_IT_HAPPENED", "ST-release-blank", "   ")
                .await
                .unwrap()
                .status()
                .is_success()
        );
        within(|| async {
            sqlx::query_scalar::<_, bool>(
                "SELECT (SELECT processed_at IS NOT NULL FROM city_events WHERE n=3)
                    AND (SELECT NOT dirty FROM engine_cases WHERE id='release-case')",
            )
            .fetch_one(&pool)
            .await
            .unwrap_or(false)
        })
        .await;
        assert_eq!(releases().await.unwrap(), 0);
    } else if caller == ReleaseCaller::Owner {
        let receipt_n = if required == "STATEMENT" {
            pending("HOW_IT_HAPPENED").await;
            assert_eq!(releases().await.unwrap(), 0);
            assert!(
                answer(
                    3,
                    "HOW_IT_HAPPENED",
                    "ST-release-fixture",
                    "The records show a mistaken hold."
                )
                .await
                .unwrap()
                .status()
                .is_success()
            );
            4
        } else {
            3
        };
        pending("RELEASE_FREEZE").await;
        let request: Value = sqlx::query_scalar(
            "SELECT request FROM engine_actions WHERE city_action='RELEASE_FREEZE'",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(request["freeze_id"], HOLD);
        assert_eq!(request["basis"], POLICY);
        assert_eq!(
            request["evidence"],
            if required == "STATEMENT" {
                json!(["ST-release-fixture", TRACE, ACCOUNT])
            } else {
                json!([TRACE, ACCOUNT])
            }
        );
        assert!(
            send(
                receipt_n,
                "ACTION_RESULT",
                json!({"action_id":"RELEASE_FREEZE",
            "result":{"status":"ACCEPTED"}})
            )
            .await
            .unwrap()
            .status()
            .is_success()
        );
        within(|| async {
            sqlx::query_scalar::<_, bool>(
                "SELECT closed AND state->'record'->>'outcome'='RELEASED'
                FROM engine_cases WHERE id='release-case'",
            )
            .fetch_one(&pool)
            .await
            .unwrap()
        })
        .await;
        assert_eq!(releases().await.unwrap(), 1);
    } else {
        pending("SEND_CODE").await;
        assert!(
            send(
                3,
                "ACTION_RESULT",
                json!({"action_id":"SEND_CODE",
            "result":{"phone":"01700000000","code":"123456"}})
            )
            .await
            .unwrap()
            .status()
            .is_success()
        );
        pending("ONE_TIME_CODE").await;
        assert!(
            answer(4, "ONE_TIME_CODE", "code-evidence", "123456")
                .await
                .unwrap()
                .status()
                .is_success()
        );
        pending("RECENT_ACTIVITY").await;
        assert_eq!(releases().await.unwrap(), 0);
        // A recent SIM change requires a second fact even when the transfer reference matches.
        let activity = if caller == ReleaseCaller::RecentSim {
            TRACE
        } else {
            "TX-unrelated"
        };
        assert!(
            answer(5, "RECENT_ACTIVITY", "activity-evidence", activity)
                .await
                .unwrap()
                .status()
                .is_success()
        );
        within(|| async {
            sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM engine_cases,
                jsonb_array_elements(state->'record'->'steps') step WHERE id='release-case' AND NOT dirty
                AND step->>'kind'='RELEASE' AND step->>'result'='HELD'
                AND step->>'reason'='Independent ownership verification did not pass.')")
                .fetch_one(&pool).await.unwrap()
        }).await;
        assert_eq!(releases().await.unwrap(), 0);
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

// The production benchmark transport uses HTTPS, even for a local stub.
struct SolStub {
    child: std::process::Child,
    url: String,
    dir: std::path::PathBuf,
}

impl SolStub {
    fn start() -> Self {
        use std::{io::{BufRead, BufReader}, process::Stdio};

        let mut child = Command::new("python3")
            .args(["-u", "-c", r#"
import http.server, json, pathlib, ssl, subprocess, sys, tempfile, threading

class Stub(http.server.BaseHTTPRequestHandler):
    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        data = json.loads(body['input'][0]['content'][0]['text'])
        if 'current_evidence' in data:
            with (directory / 'requests').open('a') as requests:
                requests.write(json.dumps(data['current_evidence'][2]['detail']) + '\n')
        verdict = dict(disposition='unclear', confidence=0.6,
            evidence_ids=['current_trace', 'account_activity'],
            reason_code='conflicting_signals', uncertainty_code='weak_signal')
        reply = json.dumps(dict(status='completed', usage=dict(input_tokens=100, output_tokens=30),
            output=[dict(type='message', role='assistant',
                content=[dict(type='output_text', text=json.dumps(verdict))])])).encode()
        self.send_response(200)
        self.send_header('Content-Type', 'application/json')
        self.send_header('Content-Length', str(len(reply)))
        self.send_header('X-Proxy-Source', 'plan')
        self.end_headers()
        self.wfile.write(reply)

    def log_message(self, *_):
        pass

with tempfile.TemporaryDirectory(prefix='gh-test-sol-') as temporary:
    directory = pathlib.Path(temporary)
    def openssl(*args):
        subprocess.run(['openssl', *args], cwd=directory, check=True,
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)

    openssl('req', '-x509', '-newkey', 'rsa:2048', '-nodes',
        '-keyout', 'ca.key', '-out', 'ca.pem', '-subj', '/CN=Golden Hour test CA')
    openssl('req', '-new', '-newkey', 'rsa:2048', '-nodes',
        '-keyout', 'key.pem', '-out', 'request.csr',
        '-subj', '/CN=127.0.0.1', '-addext', 'subjectAltName=IP:127.0.0.1')
    openssl('x509', '-req', '-in', 'request.csr', '-CA', 'ca.pem', '-CAkey', 'ca.key',
        '-CAcreateserial', '-out', 'cert.pem', '-copy_extensions', 'copy')
    with http.server.HTTPServer(('127.0.0.1', 0), Stub) as server:
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        context.load_cert_chain(directory / 'cert.pem', directory / 'key.pem')
        server.socket = context.wrap_socket(server.socket, server_side=True)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        print(f'https://127.0.0.1:{server.server_port}/v1')
        print(directory)
        sys.stdin.read()
"#])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn().unwrap();
        let mut output = BufReader::new(child.stdout.take().unwrap()).lines();
        let url = output.next().unwrap().unwrap();
        let dir = output.next().unwrap().unwrap().into();
        Self { child, url, dir }
    }

    fn activities(&self) -> Vec<Value> {
        std::fs::read_to_string(self.dir.join("requests"))
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }
}

impl Drop for SolStub {
    fn drop(&mut self) {
        drop(self.child.stdin.take());
        let _ = self.child.wait();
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
async fn panel_unresolved_at_close(pool: PgPool) {
    const ROOT: &str = "TX-sandbox-origin";
    const TRANSFER_AT: &str = "2041-05-01T10:00:00Z";
    const OUT_AT: &str = "2041-05-01T10:02:00Z";
    const CITY_NOW: &str = "2041-05-01T10:04:00Z";
    let recovered = Arc::new(std::sync::atomic::AtomicBool::new(false));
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
                lookup.fetch_add(1, Ordering::SeqCst);
                (503, json!({"error":"BANK_UNAVAILABLE"}))
            } else if path.ends_with("/close") {
                (200, json!({"case_id":"sandbox-case-0","outcome":"REJECTED"}))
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
                    "2041-05-01T10:59:44Z"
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
            .env("DATABASE_URL", pool.connect_options().to_url_lossy().as_str())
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
        send(json!({"run_id":"sandbox-run","n":1,"kind":"RUN_STARTED","at":TRANSFER_AT,
            "starts_at":TRANSFER_AT,"ends_at":"2041-05-01T11:00:00Z","seconds_per_minute":9}))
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
    recovered.store(true, Ordering::SeqCst);
    within(|| async {
        sqlx::query_scalar::<_, bool>("SELECT closed FROM engine_cases")
            .fetch_one(&pool)
            .await
            .unwrap_or(false)
    })
    .await;
    let record: Value = sqlx::query_scalar("SELECT record FROM case_records")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(record["outcome"], "REJECTED");
    assert_eq!(record["unsure"], true);
    server.abort();
}
