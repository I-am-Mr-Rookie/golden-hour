#[path = "../src/portal.rs"]
mod portal;

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode as Code, header},
    response::Response,
};
use serde_json::{Value, json};
use sqlx::{
    AssertSqlSafe, PgPool,
    postgres::{PgConnectOptions, PgPoolOptions},
};
use tower::ServiceExt;

const ORIGIN: &str = "https://portal-fixture.invalid";

async fn call(
    app: &Router,
    method: &str,
    path: &str,
    origin: Option<&str>,
    session: Option<&str>,
    body: Value,
) -> Response {
    let mut request = Request::builder().method(method).uri(path);
    if let Some(origin) = origin {
        request = request.header(header::ORIGIN, origin);
    }
    if let Some(session) = session {
        request = request.header(header::COOKIE, session);
    }
    let body = if body.is_null() {
        Body::empty()
    } else {
        request = request.header(header::CONTENT_TYPE, "application/json");
        Body::from(body.to_string())
    };
    app.clone()
        .oneshot(request.body(body).unwrap())
        .await
        .unwrap()
}

struct Client<'a> {
    app: &'a Router,
    session: Option<String>,
}

impl<'a> Client<'a> {
    fn new(app: &'a Router) -> Self {
        Self { app, session: None }
    }

    async fn request(&self, method: &str, path: &str, body: Value) -> Response {
        call(
            self.app,
            method,
            path,
            (method != "GET").then_some(ORIGIN),
            self.session.as_deref(),
            body,
        )
        .await
    }

    async fn status(&self, expected: Code, method: &str, path: &str, body: Value) {
        let response = self.request(method, path, body).await;
        assert_eq!(response.status(), expected, "{method} {path}");
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    }

    async fn payload(&self, method: &str, path: &str, body: Value) -> Value {
        let response = self.request(method, path, body).await;
        assert_eq!(response.status(), Code::OK, "{method} {path}");
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        let bytes = to_bytes(response.into_body(), 1_048_576).await.unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    async fn sign_in(app: &'a Router, path: &str, credentials: Value) -> Self {
        let response = call(app, "POST", path, Some(ORIGIN), None, credentials).await;
        assert_eq!(response.status(), Code::OK, "POST {path}");
        let cookie = response.headers()[header::SET_COOKIE].to_str().unwrap();
        for attribute in [
            "; Path=/",
            "; HttpOnly",
            "; Secure",
            "; SameSite=Strict",
            "; Max-Age=",
        ] {
            assert!(cookie.contains(attribute), "missing {attribute}");
        }
        Self {
            app,
            session: Some(cookie.split(';').next().unwrap().to_owned()),
        }
    }
}

#[tokio::test]
async fn unauthenticated_reads_and_cross_origin_writes_are_denied_before_storage() {
    const BACKUP: &str = "https://backup.portal-fixture.invalid";
    let pool = PgPoolOptions::new()
        .connect_lazy("postgres://fixture@127.0.0.1:1/fixture")
        .unwrap();
    let exported = portal::router(pool.clone());
    Client::new(&exported)
        .status(Code::UNAUTHORIZED, "GET", "/api/me", Value::Null)
        .await;
    let app = portal::router_for_origin(pool, Some(format!("{ORIGIN}, {BACKUP}")));
    let anonymous = Client::new(&app);
    for path in [
        "/api/me",
        "/api/banks",
        "/api/ai/status",
        "/api/cases",
        "/api/cases/sample",
        "/api/notices",
        "/api/documents",
    ] {
        anonymous
            .status(Code::UNAUTHORIZED, "GET", path, Value::Null)
            .await;
    }
    for (origin, expected) in [
        (None, Code::FORBIDDEN),
        (Some("null"), Code::FORBIDDEN),
        (
            Some("https://other.portal-fixture.invalid"),
            Code::FORBIDDEN,
        ),
        (Some(ORIGIN), Code::BAD_REQUEST),
        (Some(BACKUP), Code::BAD_REQUEST),
    ] {
        let response = call(&app, "POST", "/api/login", origin, None, json!({})).await;
        assert_eq!(response.status(), expected);
        let bytes = to_bytes(response.into_body(), 4096).await.unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert!(body["error"].is_string() && body["message"].is_string());
    }
    let request = Request::post("/api/logout")
        .header(header::ORIGIN, ORIGIN)
        .header(header::ORIGIN, "https://foreign-fixture.invalid")
        .body(Body::empty())
        .unwrap();
    assert_eq!(
        app.clone().oneshot(request).await.unwrap().status(),
        Code::FORBIDDEN
    );
    let browser_write = Request::post("/api/logout")
        .header(header::ORIGIN, BACKUP)
        .header("sec-fetch-site", "same-site")
        .body(Body::empty())
        .unwrap();
    assert_eq!(
        app.clone().oneshot(browser_write).await.unwrap().status(),
        Code::FORBIDDEN
    );
    anonymous
        .status(Code::NOT_FOUND, "GET", "/api/unknown", Value::Null)
        .await;
    let same_origin = Request::post("/api/logout")
        .header(header::ORIGIN, BACKUP)
        .header("sec-fetch-site", "same-origin")
        .body(Body::empty())
        .unwrap();
    assert_eq!(app.oneshot(same_origin).await.unwrap().status(), Code::OK);
}

#[tokio::test]
#[ignore = "requires TEST_DATABASE_URL pointing to a disposable PostgreSQL database"]
async fn approval_suspension_scoping_and_notice_changes_survive_across_requests() {
    let database = std::env::var("TEST_DATABASE_URL").expect("set TEST_DATABASE_URL");
    let fixture = format!(
        "portal_{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    let base = PgPool::connect(&database)
        .await
        .expect("connect to disposable database");
    // The SQL identifier is a fixed prefix plus decimal clock digits, not request input.
    sqlx::query(AssertSqlSafe(format!("CREATE SCHEMA {fixture}")))
        .execute(&base)
        .await
        .unwrap();
    let options = database
        .parse::<PgConnectOptions>()
        .unwrap()
        .options([("search_path", fixture.as_str())]);
    let pool = PgPoolOptions::new()
        .connect_with(options.clone())
        .await
        .unwrap();
    sqlx::migrate!().run(&pool).await.expect("apply migrations");
    portal::bootstrap(&pool)
        .await
        .expect("read bootstrap configuration");
    let admin_email = format!("ops-{fixture}@example.invalid");
    let one_email = format!("one-{fixture}@example.invalid");
    let two_email = format!("two-{fixture}@example.invalid");
    let password = format!("fictional-fixture-{fixture}");
    let creds = |email: &str| json!({"email":email,"password":password});
    portal::seed_user(&pool, &admin_email, &password, None)
        .await
        .unwrap();
    portal::seed_user(&pool, &two_email, &password, Some("OHB"))
        .await
        .unwrap();
    let configured = json!({
        "enabled": true,
        "primary": {"provider": "openai", "small_model": "fixture-small", "strong_model": null, "mode": "official"},
        "backup": {"provider": "meta", "model": "fixture-backup"}
    });
    let unwired = portal::router_for_origin(pool.clone(), Some(ORIGIN.into()));
    let app = unwired
        .clone()
        .layer(axum::Extension(portal::AiStatus::new(configured.clone())));
    let admin = Client::sign_in(&app, "/api/login", creds(&admin_email)).await;
    assert_eq!(
        admin.payload("GET", "/api/ai/status", Value::Null).await,
        configured
    );
    let missing = Client {
        app: &unwired,
        session: admin.session.clone(),
    };
    missing
        .status(
            Code::SERVICE_UNAVAILABLE,
            "GET",
            "/api/ai/status",
            Value::Null,
        )
        .await;
    let other = Client::sign_in(&app, "/api/login", creds(&two_email)).await;
    other
        .status(Code::FORBIDDEN, "GET", "/api/ai/status", Value::Null)
        .await;
    let anonymous = Client::new(&app);
    let signup = |i| {
        anonymous.request(
            "POST", "/api/signup",
            json!({"bank":"SKY","email":format!("queue-{i}-{fixture}@example.invalid"),"password":password}),
        )
    };
    let (one, two, three) = tokio::join!(signup(1), signup(2), signup(3));
    for response in [one, two, three] {
        assert_eq!(response.status(), Code::OK);
    }
    anonymous
        .status(Code::UNAUTHORIZED, "POST", "/api/login", creds(&one_email))
        .await;
    let first = Client::sign_in(
        &app,
        "/api/signup",
        json!({"bank":"DOEL","email":one_email,"password":password}),
    )
    .await;
    let me = first.payload("GET", "/api/me", Value::Null).await;
    assert_eq!(me["status"], "pending");
    for path in ["/api/cases", "/api/documents", "/api/ai/status"] {
        first
            .status(Code::FORBIDDEN, "GET", path, Value::Null)
            .await;
    }
    let notice = |body: &str| json!({"title":"Hours","body":body});
    first
        .status(
            Code::FORBIDDEN,
            "POST",
            "/api/notices",
            notice("Pending notice"),
        )
        .await;
    other
        .status(Code::FORBIDDEN, "GET", "/api/banks", Value::Null)
        .await;
    let banks = admin.payload("GET", "/api/banks", Value::Null).await;
    let bank_path = |email: &str| {
        let record = banks["banks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|record| record["email"] == email)
            .unwrap();
        format!("/api/banks/{}", record["id"].as_i64().unwrap())
    };
    let first_bank = bank_path(&one_email);
    let status = |value: &str| json!({"status":value});
    other
        .status(Code::FORBIDDEN, "PATCH", &first_bank, status("approved"))
        .await;
    admin
        .status(Code::OK, "PATCH", &first_bank, status("approved"))
        .await;
    anonymous
        .status(
            Code::UNAUTHORIZED,
            "POST",
            "/api/login",
            json!({"email":one_email,"password":"incorrect test password"}),
        )
        .await;

    let run: i64 = sqlx::query_scalar("INSERT INTO city_runs(city_url, city_instance, external_run_id) VALUES ('https://city-fixture.invalid', $1, 'temporary-fixture') RETURNING id")
        .bind(&fixture).fetch_one(&pool).await.unwrap();
    let shared = format!("{fixture}-shared");
    let hidden = format!("{fixture}-hidden");
    let own = format!("{fixture}-own");
    let tag = "foreign-private-fixture";
    sqlx::query("INSERT INTO city_events (run_id,n,kind,payload,processed_at) VALUES ($1,1,'RULE_CHANGE','{}',now())")
        .bind(run).execute(&pool).await.unwrap();
    sqlx::query(
        "INSERT INTO city_event_quarantine (run_id,n,bank,raw_payload) VALUES ($1,1,'DOEL',$2)",
    )
    .bind(run)
    .bind(tag.as_bytes())
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO engine_failures (run_id,n,kind) VALUES ($1,2,'RULE_CHANGE')")
        .bind(run)
        .execute(&pool)
        .await
        .unwrap();
    let failures = "/api/event-failures";
    anonymous
        .status(Code::UNAUTHORIZED, "GET", failures, Value::Null)
        .await;
    first
        .status(Code::FORBIDDEN, "GET", failures, Value::Null)
        .await;
    assert_eq!(
        admin.payload("GET", failures, Value::Null).await,
        json!({"failures":[
            {"run_id":run,"n":2,"kind":"RULE_CHANGE","reason":"ENGINE_PROCESSING_FAILED"},
            {"run_id":run,"n":1,"kind":"RULE_CHANGE","reason":"UNREADABLE_PAYLOAD"}
        ]})
    );
    let record = json!({
        "id":shared,"run":"temporary-fixture","status":"OPEN","stolen":42,"frozen":12,
        "banks":["DOEL","OHB"],"llm_cost_usd":0.5,"linked":[own,hidden],
        "callers":[{"bank":"DOEL","name":"Synthetic reporter","message":"Synthetic report","at":"08:00"},{"bank":"OHB","name":tag,"message":tag,"at":"08:01"}],
        "talk":[{"bank":"DOEL","from":"CALLER","text":"Synthetic report","at":"08:00","evidence":["local-proof"]},{"bank":"OHB","from":"US","text":tag,"at":"08:02","evidence":[tag]}],
        "accounts":[{"bank":"DOEL","account":"own-endpoint","role":"CALLER","why":["Verified owner"],"evidence":["local-proof"],"frozen":0},{"bank":"OHB","account":tag,"role":"SUSPECTED","why":[tag],"evidence":[tag],"frozen":12}],
        "steps":[
            {"bank":"DOEL","title":"Own step","input_tokens":5,"output_tokens":2,"cached_tokens":1,"estimated":true,"cost_usd":0.1,"repeat_count":3,"evidence":["synthetic-evidence",{"private":tag}]},
            {"bank":"OHB","at":"08:03","kind":"FREEZE","result":"REJECTED","title":tag,"reason":tag,"cost_usd":0.4,"repeat_count":tag},
            {"bank":"DOEL","at":"08:04","kind":"CLOSE","result":"REJECTED"}
        ],
        "money":[{"from_bank":"DOEL","to_bank":"OHB","from":"own-endpoint","to":tag,"amount":42,"at":"08:00","ref":tag}],
        "freezes":[{"bank":"OHB","account":tag,"id":tag,"amount":12,"status":"ACTIVE","basis":tag}],
        "unrecognized":tag
    });
    for (id, row) in [
        (&shared, record),
        (&hidden, json!({"banks":["OHB"]})),
        (&own, json!({"banks":["DOEL"]})),
    ] {
        sqlx::query("INSERT INTO case_records (run_id, id, record) VALUES ($1, $2, $3)")
            .bind(run)
            .bind(id)
            .bind(row)
            .execute(&pool)
            .await
            .unwrap();
    }
    let case = format!("/api/cases/{shared}");
    let details = first.payload("GET", &case, Value::Null).await;
    assert!(!details.to_string().contains(tag));
    assert_eq!(details["callers"][0]["name"], "Synthetic reporter");
    assert_eq!(details["callers"].as_array().unwrap().len(), 1);
    assert_eq!(details["callers"][0]["message"], "Synthetic report");
    assert_eq!(details["callers"][0]["at"], "08:00");
    assert_eq!(
        details["talk"],
        json!([{"bank":"DOEL","from":"CALLER","text":"Synthetic report","at":"08:00","evidence":["local-proof"]}])
    );
    assert_eq!(
        details["accounts"],
        json!([
            {"bank":"DOEL","account":"own-endpoint","role":"CALLER","why":["Verified owner"],"evidence":["local-proof"],"frozen":0},
            {"bank":"OHB","role":"SUSPECTED","frozen":12}
        ])
    );
    assert_eq!(details["steps"][0]["title"], "Own step");
    assert_eq!(details["steps"][0]["input_tokens"], 5);
    assert_eq!(details["steps"][0]["output_tokens"], 2);
    assert_eq!(details["steps"][0]["cached_tokens"], 1);
    assert_eq!(details["steps"][0]["estimated"], true);
    assert_eq!(details["steps"][0]["repeat_count"], 3);
    let admin_details = admin.payload("GET", &case, Value::Null).await;
    assert_eq!(
        admin_details["callers"][1],
        json!({"bank":"OHB","name":tag,"message":tag,"at":"08:01"})
    );
    assert_eq!(
        admin_details["talk"][1],
        json!({"bank":"OHB","from":"US","text":tag,"at":"08:02","evidence":[tag]})
    );
    assert_eq!(
        admin_details["accounts"][1],
        json!({"bank":"OHB","account":tag,"role":"SUSPECTED","why":[tag],"evidence":[tag],"frozen":12})
    );
    assert!(admin_details["steps"][1].get("repeat_count").is_none());
    assert_eq!(
        details["steps"][0]["evidence"],
        json!(["synthetic-evidence"])
    );
    assert_eq!(details["llm_cost_usd"], 0.1);
    assert_eq!(
        details["freezes"][0],
        json!({"bank":"OHB","amount":12,"status":"ACTIVE"})
    );
    assert_eq!(
        details["money"][0],
        json!({"from_bank":"DOEL","to_bank":"OHB","from":"own-endpoint","amount":42,"at":"08:00"})
    );
    assert_eq!(details["linked"], json!([own]));
    let cases = first.payload("GET", "/api/cases", Value::Null).await;
    assert!(!cases.to_string().contains(tag) && !cases.to_string().contains(&hidden));
    assert_eq!(cases["failures"], json!([]));
    let hidden_case = format!("/api/cases/{hidden}");
    for path in [hidden_case.as_str(), "/api/cases/%FF", "/api/cases/%00"] {
        first
            .status(Code::NOT_FOUND, "GET", path, Value::Null)
            .await;
    }
    let correction = json!({"reason":"fixture correction"});
    first
        .status(
            Code::NOT_FOUND,
            "POST",
            &format!("{hidden_case}/corrections"),
            correction.clone(),
        )
        .await;
    first
        .status(Code::OK, "POST", &format!("{case}/corrections"), correction)
        .await;
    assert_eq!(
        other.payload("GET", &case, Value::Null).await["corrections"],
        json!([])
    );
    let admin_case = admin.payload("GET", &case, Value::Null).await;
    assert_eq!(admin_case["freezes"][0]["account"], tag);
    assert_eq!(admin_case["corrections"][0]["reason"], "fixture correction");
    let admin_cases = admin.payload("GET", "/api/cases", Value::Null).await;
    assert_eq!(
        admin_cases["failures"],
        json!([{"case_id":shared,"bank":"OHB","at":"08:03","kind":"FREEZE","result":"REJECTED"}])
    );

    let local_doc = format!("{fixture}-bank-doc");
    let city_doc = format!("{fixture}-city-doc");
    let other_doc = format!("{fixture}-other-doc");
    let invalid_doc = format!("{fixture}-third-party-doc");
    let document = |id: &str, issuer: &str, body: Option<&str>| json!({"id":id,"issuer":issuer,"title":"Synthetic document","body":body});
    portal::store_documents(
        &pool,
        &[
            document(&local_doc, "DOEL", Some("Original text")),
            document(&city_doc, "CITY", None),
            document(&other_doc, "OHB", Some("Private bank text")),
            document(&invalid_doc, "THIRD_PARTY", Some("Not official")),
        ],
    )
    .await
    .unwrap();
    portal::store_documents(&pool, &[document(&local_doc, "DOEL", Some("Updated text"))])
        .await
        .unwrap();
    let docs = first.payload("GET", "/api/documents", Value::Null).await;
    let docs = docs["documents"].as_array().unwrap();
    assert_eq!(
        docs.iter().find(|doc| doc["id"] == local_doc).unwrap()["body"],
        "Updated text"
    );
    assert!(docs.iter().find(|doc| doc["id"] == city_doc).unwrap()["body"].is_null());
    assert!(
        !docs
            .iter()
            .any(|doc| doc["id"] == other_doc || doc["id"] == invalid_doc)
    );

    let created = first
        .payload("POST", "/api/notices", notice("First version"))
        .await;
    let notice_path = format!("/api/notices/{}", created["id"].as_i64().unwrap());
    other
        .status(Code::NOT_FOUND, "PUT", &notice_path, notice("Wrong bank"))
        .await;
    other
        .status(Code::NOT_FOUND, "DELETE", &notice_path, Value::Null)
        .await;
    assert_eq!(
        first
            .payload("PUT", &notice_path, notice("Second version"))
            .await["body"],
        "Second version"
    );
    assert_eq!(
        first.payload("GET", "/api/notices", Value::Null).await["notices"][0]["body"],
        "Second version"
    );
    first
        .status(Code::OK, "DELETE", &notice_path, Value::Null)
        .await;
    assert_eq!(
        first.payload("GET", "/api/notices", Value::Null).await["notices"],
        json!([])
    );

    sqlx::query(
        "INSERT INTO engine_replies (run_id,n,reply,cost_microusd)
         VALUES ($1,6,'Synthetic reply',250000), ($1,7,'Invalid cost',-1)",
    )
    .bind(run)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO city_events (run_id,n,kind,payload,processed_at)
         SELECT $1,n,'RULE_CHANGE','{}',now() FROM generate_series(3,5) n",
    )
    .bind(run)
    .execute(&pool)
    .await
    .unwrap();
    let attempts = json!([
        {"stage":"SOURCE","reason":"Source text prepared.","usage":{"cost_microusd":150000}},
        null,
        {"usage":null},
        {"usage":{}},
        {"usage":{"cost_microusd":"invalid"}},
        {"usage":{"cost_microusd":-1}},
        {"usage":{"cost_microusd":9223372036854775808u64}}
    ]);
    sqlx::query(
        "INSERT INTO engine_rule_reads (run_id,n,attempts)
         VALUES ($1,3,$2), ($1,4,'{}'), ($1,5,'null')",
    )
    .bind(run)
    .bind(attempts)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        first.payload("GET", "/api/cases", Value::Null).await["total_cost_usd"],
        cases["total_cost_usd"]
    );
    assert_eq!(
        admin.payload("GET", "/api/cases", Value::Null).await["total_cost_usd"],
        admin_cases["total_cost_usd"].as_f64().unwrap() + 0.4
    );

    let restarted = portal::router_for_origin(
        PgPoolOptions::new().connect_with(options).await.unwrap(),
        Some(ORIGIN.into()),
    );
    let recovered = Client {
        app: &restarted,
        session: first.session.clone(),
    };
    recovered.status(Code::OK, "GET", &case, Value::Null).await;
    admin
        .status(Code::OK, "PATCH", &first_bank, status("suspended"))
        .await;
    recovered
        .status(Code::UNAUTHORIZED, "GET", &case, Value::Null)
        .await;
    anonymous
        .status(Code::FORBIDDEN, "POST", "/api/login", creds(&one_email))
        .await;
    admin
        .status(Code::OK, "PATCH", &first_bank, status("approved"))
        .await;
    first
        .status(Code::UNAUTHORIZED, "GET", &case, Value::Null)
        .await;
    let replacement = Client::sign_in(&app, "/api/login", creds(&one_email)).await;
    replacement
        .status(Code::OK, "POST", "/api/logout", Value::Null)
        .await;
    replacement
        .status(Code::UNAUTHORIZED, "GET", "/api/me", Value::Null)
        .await;
    sqlx::query("UPDATE portal_sessions SET expires_at = now() WHERE user_id = (SELECT id FROM portal_users WHERE email = $1)")
        .bind(&two_email).execute(&pool).await.unwrap();
    other
        .status(Code::UNAUTHORIZED, "GET", "/api/me", Value::Null)
        .await;
    admin
        .status(
            Code::OK,
            "PATCH",
            &bank_path(&two_email),
            status("suspended"),
        )
        .await;
    portal::seed_user(&pool, &two_email, &password, Some("OHB"))
        .await
        .unwrap();
    anonymous
        .status(Code::FORBIDDEN, "POST", "/api/login", creds(&two_email))
        .await;
    sqlx::query(AssertSqlSafe(format!("DROP SCHEMA {fixture} CASCADE")))
        .execute(&base)
        .await
        .unwrap();
}
