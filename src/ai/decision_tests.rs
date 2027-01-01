use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use axum::{Json, Router, extract::State, http::StatusCode, routing::post};
use sqlx::PgPool;

use super::*;

type Hits = Arc<Mutex<Vec<(&'static str, Value)>>>;
const SCOPE: BudgetScope<'_> = BudgetScope {
    caller: "decision-test-caller",
    run: "decision-test-run",
};

#[tokio::test]
async fn decision_environment_requires_its_key_only_when_enabled() {
    const TEST: &str = "decision_environment_requires_its_key_only_when_enabled";
    if let Ok(case) = std::env::var("TEST_DECISION_CONFIG") {
        let pool = PgPool::connect_lazy("postgres://synthetic@127.0.0.1:1/unavailable").unwrap();
        match case.as_str() {
            "unset" | "empty" => assert!(!AiClient::from_env(pool).unwrap().decision_enabled()),
            "caller-cap" => assert_eq!(
                AiClient::from_env(pool).err().unwrap().reason,
                "Invalid AI spend limits",
            ),
            "enabled" => assert!(AiClient::from_env(pool).unwrap().decision_enabled()),
            "missing-key" => assert_eq!(
                AiClient::from_env(pool).err().unwrap().reason,
                "AI_DECISION_MODEL requires a valid OPENROUTER_API_KEY",
            ),
            "invalid-model" => assert_eq!(
                AiClient::from_env(pool).err().unwrap().reason,
                "Invalid AI_DECISION_MODEL setting",
            ),
            _ => unreachable!(),
        }
        return;
    }
    let (_, module) = module_path!().split_once("::").unwrap();
    for (case, model, key) in [
        ("unset", None, None),
        ("caller-cap", None, None),
        ("empty", Some(""), None),
        ("missing-key", Some("google/gemini-decision-2"), None),
        (
            "invalid-model",
            Some("google/another-model"),
            Some("synthetic"),
        ),
        (
            "enabled",
            Some("google/gemini-decision-2"),
            Some("synthetic"),
        ),
    ] {
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", &format!("{module}::{TEST}")])
            .env_clear()
            .env("TEST_DECISION_CONFIG", case)
            .env("OPENAI_API_KEY", "synthetic");
        if case == "caller-cap" {
            command.env("AI_CALLER_DAILY_MICROUSD", "750001");
        }
        if let Some(model) = model {
            command.env("AI_DECISION_MODEL", model);
        }
        if let Some(key) = key {
            command.env("OPENROUTER_API_KEY", key);
        }
        let output = command.output().unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "{case}: {stdout}"
        );
    }
}

fn assessment(confidence: f64, ids: &[&str]) -> Value {
    json!({
        "disposition": "involved", "confidence": confidence, "evidence_ids": ids,
        "reason_code": "trace_and_independent_signals", "uncertainty_code": null,
    })
}

fn form(verdict: &str, confidence: f64, cite: f64) -> Value {
    let mut probabilities = json!({"involved": 0.0, "honest": 0.0, "unclear": 0.0});
    probabilities[verdict] = json!(confidence);
    json!({
        "answers": {
            "verdict": {"choice": verdict, "probabilities": probabilities},
            "reason": {"choice": if verdict == "honest" {"ordinary_activity"} else {"trace_and_independent_signals"}},
            "ev_trace": {"noul": cite}, "ev_history": {"noul": 0.49},
        },
        "usage": {"prompt_tokens": 101, "completion_tokens": 400, "cost": 0.0000101},
    })
}

async fn endpoints(
    pool: PgPool,
    answer: (StatusCode, Value),
    delay: Duration,
    sol: Value,
) -> (AiClient, String, Hits) {
    let hits = Hits::default();
    let app = Router::new()
        .route(
            "/api/v1/decisions",
            post(
                move |State(hits): State<Hits>,
                      headers: axum::http::HeaderMap,
                      Json(body): Json<Value>| {
                    let answer = answer.clone();
                    async move {
                        assert_eq!(headers["authorization"], "Bearer synthetic");
                        hits.lock().unwrap().push(("decision", body));
                        tokio::time::sleep(delay).await;
                        (answer.0, Json(answer.1))
                    }
                },
            ),
        )
        .route(
            "/v1/responses",
            post(move |State(hits): State<Hits>, Json(body): Json<Value>| {
                let sol = sol.clone();
                async move {
                    hits.lock().unwrap().push(("sol", body));
                    Json(json!({
                        "status": "completed", "usage": {"input_tokens": 100, "output_tokens": 30},
                        "output": [{"type":"message", "role":"assistant", "content":[
                            {"type":"output_text", "text":sol.to_string()}
                        ]}],
                    }))
                }
            }),
        )
        .with_state(hits.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let ai = AiClient::synthetic(
        pool,
        format!("{base}/v1/responses").parse().unwrap(),
        reqwest::header::HeaderValue::from_static("Bearer synthetic"),
        None,
    );
    (ai, base, hits)
}

fn evidence() -> [Evidence; 2] {
    [
        Evidence {
            id: "trace".into(),
            detail: json!({"amount": 42}),
        },
        Evidence {
            id: "history".into(),
            detail: json!({"days": 12}),
        },
    ]
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "needs isolated PostgreSQL"]
async fn off_uses_sol_only(pool: PgPool) {
    let (ai, _, hits) = endpoints(
        pool,
        (StatusCode::OK, form("honest", 0.9, 0.9)),
        Duration::ZERO,
        assessment(0.9, &["trace"]),
    )
    .await;
    assert!(!ai.decision_enabled());
    let result = ai.judge(SCOPE, &Claim::default(), &evidence()).await;
    assert_eq!(result.value.disposition, Disposition::Involved);
    let hits = hits.lock().unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].0, "sol");
    assert!(
        hits[0].1["instructions"]
            .as_str()
            .unwrap()
            .contains("How to weigh the signs:")
    );
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "needs isolated PostgreSQL"]
async fn sure_decisions_and_independent_sol_confirmation(pool: PgPool) {
    for (choice, disposition) in [
        ("involved", Disposition::Involved),
        ("honest", Disposition::Honest),
    ] {
        let (mut ai, base, hits) = endpoints(
            pool.clone(),
            (StatusCode::OK, form(choice, 0.75, 0.5)),
            Duration::ZERO,
            assessment(0.9, &["trace"]),
        )
        .await;
        ai.configure_synthetic_decision(&base);
        let result = ai.judge(SCOPE, &Claim::default(), &evidence()).await;
        assert!(!result.uncertain);
        assert_eq!(result.value.disposition, disposition);
        assert_eq!(result.value.evidence_ids, ["trace"]);
        let usage = result.usage.unwrap();
        assert_eq!(
            (usage.input_tokens, usage.output_tokens, usage.cost_microusd),
            (101, 400, 11)
        );
        assert!(!usage.estimated);
        assert_eq!(hits.lock().unwrap().len(), 1);
        let sol = ai.judge_sol(SCOPE, &Claim::default(), &evidence()).await;
        assert_eq!(sol.value.disposition, Disposition::Involved);
        assert_eq!(sol.usage.unwrap().model, "gpt-6.2-sol");
        let hits = hits.lock().unwrap();
        let body = &hits[0].1;
        assert_eq!(body["model"], "google/gemini-decision-2");
        assert_eq!(body["state"], hits[1].1["input"][0]["content"][0]["text"]);
        assert_eq!(body["questions"].as_object().unwrap().len(), 4);
        assert_eq!(body["questions"]["ev_trace"]["type"], "noul");
        let prompt = body["questions"]["verdict"]["instructions"]
            .as_str()
            .unwrap();
        assert!(prompt.contains("How to weigh the signs:"));
        assert!(!prompt.contains("Cite only"));
    }
    let records: Vec<(String, i64)> = sqlx::query_as(
        "SELECT usage->>'provider', (usage->>'cost_microusd')::bigint FROM ai_provider_calls ORDER BY id",
    ).fetch_all(&pool).await.unwrap();
    assert_eq!(
        records,
        [
            ("openrouter".into(), 11),
            ("openai".into(), 500),
            ("openrouter".into(), 11),
            ("openai".into(), 500)
        ]
    );
    let run: i64 =
        sqlx::query_scalar("SELECT micros FROM ai_spend WHERE kind = 'run' AND subject = $1")
            .bind(SCOPE.run)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(run, 1022);
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "needs isolated PostgreSQL"]
async fn uncertain_or_invalid_decisions_fall_back(pool: PgPool) {
    let mut invented = form("honest", 0.9, 0.9);
    invented["answers"]["ev_invented"] = json!({"noul": 1.0});
    for response in [
        form("honest", 0.74, 0.9),
        form("honest", 0.9, 0.49),
        form("unclear", 0.9, 0.9),
        invented,
    ] {
        let (mut ai, base, hits) = endpoints(
            pool.clone(),
            (StatusCode::OK, response),
            Duration::ZERO,
            assessment(0.9, &["trace"]),
        )
        .await;
        ai.configure_synthetic_decision(&base);
        let result = ai.judge(SCOPE, &Claim::default(), &evidence()).await;
        assert_eq!(result.value.disposition, Disposition::Involved);
        assert_eq!(result.usage.unwrap().provider, "openai");
        assert_eq!(
            hits.lock()
                .unwrap()
                .iter()
                .map(|hit| hit.0)
                .collect::<Vec<_>>(),
            ["decision", "sol"]
        );
    }
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "needs isolated PostgreSQL"]
async fn decision_cannot_spend_past_the_run_limit(pool: PgPool) {
    let (mut ai, base, hits) = endpoints(
        pool.clone(),
        (StatusCode::OK, form("honest", 0.9, 0.9)),
        Duration::ZERO,
        assessment(0.9, &["trace"]),
    )
    .await;
    ai.configure_synthetic_decision(&base);
    sqlx::query("INSERT INTO ai_spend (kind, bucket, subject, micros) VALUES ('run', 0, $1, $2)")
        .bind(SCOPE.run)
        .bind(
            ai.status()["limits_microusd"]["openai_run"]
                .as_i64()
                .unwrap(),
        )
        .execute(&pool)
        .await
        .unwrap();
    let result = ai
        .decision_judge(SCOPE, &Claim::default(), &evidence())
        .await
        .unwrap();
    assert!(result.uncertain);
    assert_eq!(result.reason, "AI spend limit reached");
    assert!(hits.lock().unwrap().is_empty());
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "needs isolated PostgreSQL"]
async fn decision_timeout_or_error_falls_back_without_retry(pool: PgPool) {
    for (status, delay) in [
        (StatusCode::OK, Duration::from_secs(8)),
        (StatusCode::UNAUTHORIZED, Duration::ZERO),
        (StatusCode::PAYMENT_REQUIRED, Duration::ZERO),
        (StatusCode::TOO_MANY_REQUESTS, Duration::ZERO),
        (StatusCode::SERVICE_UNAVAILABLE, Duration::ZERO),
    ] {
        let (mut ai, base, hits) = endpoints(
            pool.clone(),
            (status, form("honest", 0.9, 0.9)),
            delay,
            assessment(0.9, &["trace"]),
        )
        .await;
        ai.configure_synthetic_decision(&base);
        let start = Instant::now();
        let result = ai.judge(SCOPE, &Claim::default(), &evidence()).await;
        assert_eq!(result.value.disposition, Disposition::Involved);
        assert_eq!(
            hits.lock()
                .unwrap()
                .iter()
                .map(|hit| hit.0)
                .collect::<Vec<_>>(),
            ["decision", "sol"]
        );
        if !delay.is_zero() {
            assert!(
                (Duration::from_millis(2450)..Duration::from_secs(5)).contains(&start.elapsed())
            );
        }
    }
    let failed: i64 = sqlx::query_scalar("SELECT count(*) FROM ai_provider_calls WHERE outcome = 'failed' AND usage->>'provider' = 'openrouter'")
        .fetch_one(&pool).await.unwrap();
    assert_eq!(failed, 5);
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "needs isolated PostgreSQL"]
async fn decision_total_cap_across_callers_falls_back_to_sol(pool: PgPool) {
    let (mut ai, base, hits) = endpoints(
        pool.clone(),
        (StatusCode::OK, form("honest", 0.9, 0.9)),
        Duration::ZERO,
        assessment(0.9, &["trace"]),
    )
    .await;
    ai.configure_synthetic_decision(&base);
    let first = ai.judge(SCOPE, &Claim::default(), &evidence()).await;
    assert_eq!(first.value.disposition, Disposition::Honest);
    let initial: i64 =
        sqlx::query_scalar("SELECT micros FROM ai_spend WHERE kind='decision_total'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(initial, 11);
    let openai_phase_day: i64 =
        sqlx::query_scalar("SELECT count(*) FROM ai_spend WHERE kind IN ('phase','day')")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        openai_phase_day, 0,
        "OpenRouter must not reserve or settle the OpenAI phase/day wallets"
    );
    sqlx::query("UPDATE ai_spend SET micros=1500000 WHERE kind='decision_total'")
        .execute(&pool)
        .await
        .unwrap();
    let scope = BudgetScope {
        caller: "another-caller",
        run: "another-run",
    };
    let denied = ai
        .decision_judge(scope, &Claim::default(), &evidence())
        .await
        .unwrap();
    assert_eq!(denied.reason, "AI spend limit reached");
    assert!(denied.usage.is_none());
    let fallback = ai.judge(scope, &Claim::default(), &evidence()).await;
    assert_eq!(fallback.value.disposition, Disposition::Involved);
    assert_eq!(fallback.usage.unwrap().model, "gpt-6.2-sol");
    assert_eq!(
        hits.lock()
            .unwrap()
            .iter()
            .map(|hit| hit.0)
            .collect::<Vec<_>>(),
        ["decision", "sol"]
    );
    let total: i64 = sqlx::query_scalar("SELECT micros FROM ai_spend WHERE kind='decision_total'")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(total, 1_500_000);
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "needs isolated PostgreSQL"]
async fn sol_rejects_invalid_confidence_and_sanitizes_invalid_citations(pool: PgPool) {
    for (reply, disposition, ids, reason) in [
        (
            assessment(1.1, &["trace"]),
            Disposition::Unclear,
            &[][..],
            "AI confidence out of range",
        ),
        (
            assessment(-0.1, &["trace"]),
            Disposition::Unclear,
            &[][..],
            "AI confidence out of range",
        ),
        (
            assessment(0.9, &["trace", "made-up", "trace", "history"]),
            Disposition::Involved,
            &["trace", "history"][..],
            JUDGE_INVALID_CITATIONS,
        ),
    ] {
        let (ai, _, _) = endpoints(
            pool.clone(),
            (StatusCode::OK, Value::Null),
            Duration::ZERO,
            reply,
        )
        .await;
        let result = ai.judge(SCOPE, &Claim::default(), &evidence()).await;
        assert!(result.uncertain);
        assert_eq!(result.value.disposition, disposition);
        assert_eq!(result.value.evidence_ids, ids);
        assert_eq!(result.reason, reason);
        assert_eq!(result.usage.unwrap().provider, "openai");
    }
}
