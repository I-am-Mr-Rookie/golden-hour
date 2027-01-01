use axum::{Json, Router, extract::Request};
use serde_json::{Value, json};
use sqlx::{ConnectOptions, PgPool};
use std::{process::Command, time::Duration};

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
