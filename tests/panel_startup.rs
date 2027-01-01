use axum::{Json, Router, extract::Request, http::StatusCode};
use serde_json::json;
use sha2::{Digest, Sha256};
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
async fn panel_catalog_switch_first_get_503(pool: PgPool) {
    check_catalog_switch(pool, false).await;
}

#[ignore = "requires disposable PostgreSQL"]
#[sqlx::test(migrations = "./migrations")]
async fn panel_catalog_switch_requires_approval_for_changed_digest(pool: PgPool) {
    check_catalog_switch(pool, true).await;
}

async fn check_catalog_switch(pool: PgPool, changed: bool) {
    let documents = Arc::new(AtomicUsize::new(0));
    let connects = Arc::new(AtomicUsize::new(0));
    let doc = json!({
        "id":"rule","issuer":"BCB","title":"Rule","issued":"2040-01-01","effective":"2040-01-02",
        "replaces":null,"body":"Text","attachment":null,"withdrawn_at":null
    });
    let fingerprint = format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&json!([["rule", doc, null]])).unwrap())
    );
    let fixture = Router::new().fallback({
        let documents = Arc::clone(&documents);
        let connects = Arc::clone(&connects);
        move |request: Request| {
            let doc = doc.clone();
            let documents = Arc::clone(&documents);
            let connects = Arc::clone(&connects);
            async move {
                let path = request.uri().path();
                let body = if path.ends_with("/documents") {
                    if documents.fetch_add(1, Ordering::SeqCst) == 0 && !changed {
                        return (StatusCode::SERVICE_UNAVAILABLE, Json(json!({})));
                    }
                    json!({"documents":[doc],"total":1,"offset":0,"limit":50,"next":null})
                } else if path.ends_with("/banks/BCB/connect") {
                    connects.fetch_add(1, Ordering::SeqCst);
                    json!({"bank":"BCB","connected":true})
                } else if path.ends_with("/inbox") {
                    json!({"events":[]})
                } else {
                    return (StatusCode::NOT_FOUND, Json(json!({})));
                };
                (StatusCode::OK, Json(body))
            }
        }
    });
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let city_url = format!("http://{}", socket.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(socket, fixture).await.unwrap() });
    let approved = if changed {
        "0".repeat(64)
    } else {
        fingerprint.clone()
    };
    sqlx::query(
        "INSERT INTO hydration_activation(singleton,city_url,city_instance,digest,catalog_digest,ready)
         VALUES(true,'http://127.0.0.1:1','previous',repeat('0',64),$1,true)",
    )
    .bind(approved)
    .execute(&pool)
    .await
    .unwrap();

    let port_probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = port_probe.local_addr().unwrap().port();
    drop(port_probe);
    let _process = Process(
        Command::new(env!("CARGO_BIN_EXE_golden-hour"))
            .env(
                "DATABASE_URL",
                pool.connect_options().to_url_lossy().as_str(),
            )
            .env("CITY_URL", &city_url)
            .env("CITY_KEY", "synthetic-local-only")
            .env("CITY_INSTANCE", "fixture-evaluator")
            .env("PORT", port.to_string())
            .env_remove("OPENAI_API_KEY")
            .spawn()
            .unwrap(),
    );
    let client = reqwest::Client::new();
    let url = format!("http://127.0.0.1:{port}");
    let ready = format!("{url}/readyz");
    let health = format!("{url}/healthz");
    within("HTTP listener did not start", || async {
        client
            .get(&health)
            .send()
            .await
            .is_ok_and(|r| r.status() == StatusCode::OK)
    })
    .await;
    assert_eq!(
        client.get(&ready).send().await.unwrap().status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    let join = json!({
        "run_id":"fixture-run","n":1,"kind":"BANK_JOINED","at":"2040-05-01T10:00:00Z",
        "bank":"BCB","name":"Fixture bank","token":"synthetic-offer"
    });
    assert_eq!(
        client
            .post(format!("{url}/events"))
            .bearer_auth("synthetic-local-only")
            .json(&join)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let stored: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM city_events WHERE n=1 AND kind='BANK_JOINED')",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(stored);
    within("City document request did not arrive", || async {
        documents.load(Ordering::SeqCst) > 0
    })
    .await;

    if changed {
        tokio::time::sleep(Duration::from_secs(3)).await;
        assert_eq!(
            client.get(&ready).send().await.unwrap().status(),
            StatusCode::SERVICE_UNAVAILABLE
        );
        assert_eq!(
            connects.load(Ordering::SeqCst),
            0,
            "bank connected before approval"
        );
        assert_eq!(
            documents.load(Ordering::SeqCst),
            1,
            "catalog fetched again while waiting for approval"
        );
        // Publish the operator's committed activation for this endpoint.
        sqlx::query(
            "UPDATE hydration_activation SET city_url=$1,city_instance='fixture-evaluator',
                 digest=repeat('1',64),catalog_digest=$2 WHERE singleton",
        )
        .bind(&city_url)
        .bind(&fingerprint)
        .execute(&pool)
        .await
        .unwrap();
    }

    within(
        "catalog did not become ready without restarting",
        || async {
            client
                .get(&ready)
                .send()
                .await
                .is_ok_and(|r| r.status() == StatusCode::OK)
        },
    )
    .await;
    if !changed {
        assert_eq!(documents.load(Ordering::SeqCst), 2);
    }
    within("bank did not connect after readiness", || async {
        connects.load(Ordering::SeqCst) == 1
    })
    .await;
}

struct Process(std::process::Child);
impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

async fn within<F, Fut>(message: &str, mut predicate: F)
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
    .expect(message);
}
