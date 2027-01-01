#![allow(dead_code)]

#[path = "../src"]
mod product {
    pub mod ai;
    pub mod assistance;
    pub mod city;
    #[allow(clippy::useless_conversion)]
    pub mod engine;
    pub mod hydrate;
    pub mod intake;
    #[allow(unused_imports, clippy::collapsible_if)]
    pub mod portal;
    #[allow(clippy::collapsible_if)]
    pub mod rules;
    pub mod runtime;
    pub mod trace;
}
use product::{ai, assistance, city, engine, hydrate, intake, portal, rules, runtime, trace};

use axum::{Json, Router, http::StatusCode, routing::post};
use serde_json::{Value, json};
use sqlx::PgPool;

#[sqlx::test(migrations = "./migrations")]
#[ignore = "needs isolated PostgreSQL"]
async fn synthetic_case_closes_on_meta_fallback(pool: PgPool) {
    let app = Router::new()
        .route(
            "/primary",
            post(|| async {
                let claim = json!({
                    "intent":"theft", "transfer_id":null, "amount":null, "time":null,
                    "recipient":null, "account":null, "language":"en",
                    "confidence":0.55, "quotes":["I do not recognize this payment"],
                });
                Json(json!({
                    "status":"completed", "usage":{"input_tokens":1000,"output_tokens":2048},
                    "output":[{"type":"message","role":"assistant","content":[
                        {"type":"output_text","text":claim.to_string()}
                    ]}]
                }))
            }),
        )
        .route(
            "/backup",
            post(|Json(body): Json<Value>| async move {
                assert_eq!(body["text"]["format"]["strict"], true);
                let claim = json!({
                    "intent":"theft", "transfer_id":null, "amount":null, "time":null,
                    "recipient":null, "account":null, "language":"en",
                    "confidence":0.9, "quotes":["I do not recognize this payment"],
                });
                Json(json!({
                    "status":"completed", "usage":{"input_tokens":200,"output_tokens":70},
                    "output":[{"type":"message","role":"assistant","content":[
                        {"type":"output_text","text":claim.to_string()}
                    ]}]
                }))
            }),
        )
        .route(
            "/v1/runs/synthetic-run/cases",
            post(|| async {
                (
                    StatusCode::CREATED,
                    Json(json!({"case_id":"synthetic-case"})),
                )
            }),
        )
        .route(
            "/v1/runs/synthetic-run/cases/synthetic-case/close",
            post(|Json(body): Json<Value>| async move {
                assert_eq!(body["outcome"], "REJECTED");
                Json(json!({"case_id":"synthetic-case","outcome":"REJECTED"}))
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let key = || reqwest::header::HeaderValue::from_static("Bearer synthetic");
    let engine = engine::Engine::new(
        pool.clone(),
        Some(ai::AiClient::synthetic(
            pool.clone(),
            format!("{base}/primary").parse().unwrap(),
            key(),
            Some((format!("{base}/backup").parse().unwrap(), key())),
        )),
    );
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO city_runs (city_url,city_instance,external_run_id) VALUES ($1,'synthetic','synthetic-run') RETURNING id",
    ).bind(&base).fetch_one(&pool).await.unwrap();
    sqlx::query("INSERT INTO ai_spend (kind,bucket,subject,micros) VALUES ('run',0,$1,1487000)")
        .bind(id.to_string())
        .execute(&pool)
        .await
        .unwrap();
    let run = city::CityClient::new(
        pool.clone(),
        intake::Source {
            city_url: base,
            city_instance: "synthetic".into(),
        },
        "synthetic",
    )
    .unwrap()
    .bind_run(id, "synthetic-run".into());
    let clock = runtime::Clock::fixture(
        chrono::DateTime::parse_from_rfc3339("2041-01-03T11:00:00Z").unwrap(),
        chrono::DateTime::parse_from_rfc3339("2041-01-03T11:00:30Z").unwrap(),
        false,
    );
    engine
        .event(
            &run,
            1,
            "MESSAGE",
            &json!({
                "id":"synthetic-message","bank":"SYNTHETIC", "at":clock.at.to_rfc3339(),
                "text":"I do not recognize this payment", "attachments":[],
                "customer":{"id":"synthetic-caller", "accounts":[]},
            }),
            Some(&clock),
        )
        .await
        .unwrap();
    engine
        .advance(&run, &runtime::Clock::fixture(clock.at, clock.end, true))
        .await
        .unwrap();
    let record: Value = sqlx::query_scalar("SELECT record FROM case_records")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(record["status"], "CLOSED");
    assert_eq!(record["outcome"], "REJECTED");
    let read = &record["steps"]
        .as_array()
        .unwrap()
        .iter()
        .find(|step| step["key"] == "read:1:retry")
        .unwrap()["usage"];
    assert_eq!(read["provider"], "meta");
    assert_eq!(read["fallback_cause"], "openai_cap");
    assert_eq!(read["cost_microusd"], 548);
    let durable: Value =
        sqlx::query_scalar("SELECT usage FROM ai_provider_calls WHERE outcome = 'completed' AND usage->>'provider' = 'meta'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(durable, *read);
    let charged: i64 = sqlx::query_scalar("SELECT micros FROM ai_spend WHERE kind = 'run'")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(charged, 1_496_966);
}
