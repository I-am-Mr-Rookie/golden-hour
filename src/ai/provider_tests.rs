use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use axum::{Json, Router, extract::State, http::StatusCode, routing::post};
use serde::Deserialize;

use super::*;

#[derive(Clone, Copy)]
enum Reply {
    Healthy,
    NoCredit,
    Slow,
    Down,
    Unauthorized,
    Forbidden,
    Refusal,
    Invalid,
}

async fn stub(
    State((reply, hits)): State<(Reply, Arc<AtomicUsize>)>,
    Json(_): Json<Value>,
) -> (StatusCode, Json<Value>) {
    hits.fetch_add(1, Ordering::SeqCst);
    match reply {
        Reply::NoCredit => {
            return (
                StatusCode::TOO_MANY_REQUESTS,
                Json(json!({"error":{"code":"insufficient_quota"}})),
            );
        }
        Reply::Slow => tokio::time::sleep(Duration::from_secs(2)).await,
        Reply::Down => return (StatusCode::SERVICE_UNAVAILABLE, Json(json!({}))),
        Reply::Unauthorized => return (StatusCode::UNAUTHORIZED, Json(json!({}))),
        Reply::Forbidden => return (StatusCode::FORBIDDEN, Json(json!({}))),
        _ => {}
    }
    let content = match reply {
        Reply::Refusal => json!({"type":"refusal","refusal":"synthetic decline"}),
        Reply::Invalid => json!({"type":"output_text","text":"{\"value\":42}"}),
        _ => json!({"type":"output_text","text":"{\"text\":\"ready\"}"}),
    };
    (
        StatusCode::OK,
        Json(json!({
            "status":"completed",
            "usage":{"input_tokens":1_000,"output_tokens":100,"input_tokens_details":{"cached_tokens":800}},
            "output":[{"type":"message","role":"assistant","content":[content]}],
        })),
    )
}

async fn endpoint(reply: Reply) -> (reqwest::Url, Arc<AtomicUsize>) {
    let hits = Arc::new(AtomicUsize::new(0));
    let app = Router::new()
        .route("/v1/responses", post(stub))
        .route(
            "/v1/responses/input_tokens",
            post(|| async { Json(json!({"input_tokens":1_000})) }),
        )
        .with_state((reply, Arc::clone(&hits)));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1/responses", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (url.parse().unwrap(), hits)
}

fn key() -> reqwest::header::HeaderValue {
    reqwest::header::HeaderValue::from_static("Bearer synthetic")
}

impl AiClient {
    pub(crate) fn synthetic(
        pool: PgPool,
        primary: reqwest::Url,
        key: reqwest::header::HeaderValue,
        backup: Option<(reqwest::Url, reqwest::header::HeaderValue)>,
    ) -> Self {
        let provider = |name, url, key| Provider {
            name,
            url,
            key,
            timeout: Duration::from_secs(2),
            benchmark: None,
        };
        Self {
            pool,
            http: http(false).unwrap(),
            primary: provider("openai", primary, key),
            caps: Caps::from_env().unwrap(),
            small: Model {
                id: "gpt-5.4-mini".into(),
                input_rate: 750,
                cached_rate: Some(75),
                output_rate: 4500,
                context: 400_000,
            },
            strong: None,
            decision: None,
            backup: backup.map(|(url, key)| {
                (
                    provider("meta", url, key),
                    Model::meta("muse-spark-1.2".into()).unwrap(),
                )
            }),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Answer {
    text: String,
}

async fn read(client: &AiClient, run: &str) -> Result<Metered<Answer>, AiError> {
    client
        .structured(
            BudgetScope { caller: run, run },
            ModelTier::Small,
            "Transcribe only.",
            &json!({"source":"synthetic check"}),
            Some(b"%PDF-synthetic-only"),
            super::super::object_schema(json!({"text":{"type":"string"}})),
        )
        .await
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "needs isolated PostgreSQL"]
async fn synthetic_provider_routes(pool: PgPool) {
    for (index, (primary_reply, backup_reply, reason, ok, retained)) in [
        (Reply::Healthy, Reply::Healthy, None, true, false),
        (
            Reply::NoCredit,
            Reply::Healthy,
            Some("no_credit"),
            true,
            false,
        ),
        (Reply::Slow, Reply::Healthy, Some("timeout"), true, true),
        (Reply::Down, Reply::Down, Some("unavailable"), false, true),
        (
            Reply::NoCredit,
            Reply::Invalid,
            Some("no_credit"),
            false,
            false,
        ),
        (Reply::Unauthorized, Reply::Healthy, None, false, true),
        (Reply::Forbidden, Reply::Healthy, None, false, true),
        (Reply::Refusal, Reply::Healthy, None, false, false),
        (Reply::Invalid, Reply::Healthy, None, false, false),
    ]
    .into_iter()
    .enumerate()
    {
        let (primary, primary_hits) = endpoint(primary_reply).await;
        let (backup, backup_hits) = endpoint(backup_reply).await;
        let mut client = AiClient::synthetic(pool.clone(), primary, key(), Some((backup, key())));
        client.primary.timeout = Duration::from_millis(400);
        let run = format!("synthetic-{index}");
        let result = read(&client, &run).await;
        assert_eq!(result.is_ok(), ok, "synthetic route {index}");
        assert_eq!(primary_hits.load(Ordering::SeqCst), 1);
        assert_eq!(
            backup_hits.load(Ordering::SeqCst),
            usize::from(reason.is_some())
        );
        let usage = match result {
            Ok(result) => {
                assert_eq!(result.value.text, "ready");
                result.usage
            }
            Err(err) => {
                if matches!(primary_reply, Reply::Unauthorized | Reply::Forbidden) {
                    assert_eq!(err.reason, "AI key rejected");
                }
                err.usage.expect("metered attempt")
            }
        };
        assert_eq!(usage.fallback_cause, reason);
        assert_eq!(
            usage.provider,
            if reason.is_some() { "meta" } else { "openai" }
        );
        if usage.provider == "meta" && !usage.estimated {
            assert_eq!(usage.cost_microusd, 795);
        }
        let recorded: (bool, i64) = sqlx::query_as(
            "SELECT (usage->>'estimated')::boolean, (usage->>'cost_microusd')::bigint
             FROM ai_provider_calls ORDER BY id DESC LIMIT 1 OFFSET $1",
        )
        .bind(i64::from(reason.is_some()))
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(recorded.0, retained);
        if matches!(primary_reply, Reply::NoCredit) {
            assert_eq!(recorded.1, 0);
        }
        if reason.is_some() {
            let provider_cost: i64 = sqlx::query_scalar(
                "SELECT sum((usage->>'cost_microusd')::bigint)::bigint
                 FROM (SELECT usage FROM ai_provider_calls ORDER BY id DESC LIMIT 2) AS attempts",
            )
            .fetch_one(&pool)
            .await
            .unwrap();
            let spend: i64 = sqlx::query_scalar(
                "SELECT micros FROM ai_spend WHERE kind = 'caller' AND subject = $1",
            )
            .bind(&run)
            .fetch_one(&pool)
            .await
            .unwrap();
            assert_eq!(provider_cost, spend, "ledger total for {run}");
            assert_eq!(usage.cost_microusd, spend, "case cost for {run}");
            if matches!(backup_reply, Reply::Healthy) {
                assert_eq!(usage.estimated, retained, "case estimate flag for {run}");
            }
        }
    }

    let (primary, primary_hits) = endpoint(Reply::Slow).await;
    let (backup, backup_hits) = endpoint(Reply::Healthy).await;
    let mut client = AiClient::synthetic(pool.clone(), primary, key(), Some((backup, key())));
    client.primary.timeout = Duration::from_millis(400);
    let run = "synthetic-cap";
    let remaining = 5_000_i64;
    let primary_hold = client
        .small
        .cost(client.small.context, OUTPUT_TOKENS, 0)
        .unwrap();
    let seed = client.caps.caller - primary_hold - remaining;
    budget::reserve(
        &pool,
        client.caps,
        BudgetScope { caller: run, run },
        Wallet::OpenAi,
        seed,
        0,
    )
    .await
    .unwrap()
    .unwrap();
    let err = read(&client, run).await.err().expect("backup exceeds cap");
    assert_eq!(err.reason, "AI spend limit reached");
    assert_eq!(primary_hits.load(Ordering::SeqCst), 1);
    assert_eq!(backup_hits.load(Ordering::SeqCst), 0);
    let actual: i64 =
        sqlx::query_scalar("SELECT micros FROM ai_spend WHERE kind = 'run' AND subject = $1")
            .bind(run)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(actual, seed + primary_hold);

    let (primary, primary_hits) = endpoint(Reply::Slow).await;
    let mut client = AiClient::synthetic(pool, primary, key(), None);
    client.primary.timeout = Duration::from_millis(100);
    let scope = BudgetScope {
        caller: "synthetic-doc",
        run: "synthetic-doc",
    };
    assert_eq!(
        read(&client, "synthetic-doc").await.err().unwrap().reason,
        "AI timed out"
    );
    let transcription = client
        .extract_pdf(scope, b"%PDF-synthetic-only")
        .await
        .unwrap();
    assert_eq!(transcription.value, "ready");
    assert_eq!(transcription.usage.provider, "openai");
    assert_eq!(primary_hits.load(Ordering::SeqCst), 2);
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "operator only: uses a real Meta request with a disposable database"]
async fn meta_live_operator_smoke(pool: PgPool) {
    let (primary, hits) = endpoint(Reply::NoCredit).await;
    let mut client = AiClient::from_env(pool.clone()).expect("set isolated provider settings");
    assert!(
        client.backup.is_some(),
        "configure META_API_KEY and META_MODEL"
    );
    assert!(
        client.primary.benchmark.is_none(),
        "do not use benchmark mode"
    );
    client.primary.url = primary;
    client.primary.key = key();
    client.http = http(false).unwrap();
    let result = client
        .structured::<Answer>(
            BudgetScope {
                caller: "operator-smoke",
                run: "operator-smoke",
            },
            ModelTier::Small,
            "Return the source word under the text field.",
            &json!({"word":"ready"}),
            None,
            super::super::object_schema(json!({"text":{"type":"string"}})),
        )
        .await
        .unwrap();
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    assert_eq!(result.value.text, "ready");
    assert_eq!(result.usage.provider, "meta");
    assert_eq!(result.usage.fallback_cause, Some("no_credit"));
    let recorded: String = sqlx::query_scalar(
        "SELECT usage->>'provider' FROM ai_provider_calls WHERE outcome = 'completed'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(recorded, "meta");
}
