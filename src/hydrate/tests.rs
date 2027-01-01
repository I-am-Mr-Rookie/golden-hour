use super::*;
use crate::intake::Source as CitySource;
use serde_json::json;

const QUOTE: &str = "A permanent freeze requires a verified trace.";
const PDF: &str = "%PDF-synthetic-bytes-only";

fn extraction(quote: &str) -> Extraction {
    serde_json::from_value(json!({
        "kind": "MANUAL",
        "permanent": {"quote": quote, "rule": {
            "evidence": ["TRACE"], "additional": [], "request_limit": null,
            "split": "NOT_STATED", "minutes": null, "renewable": false
        }}
    }))
    .unwrap()
}

fn source(bank: &str) -> Source {
    Source {
        doc: Document {
            id: format!("SYNTH-{bank}"),
            issuer: bank.into(),
            title: "Synthetic policy".into(),
            issued: "2001-01-01".into(),
            effective: "2001-01-02".into(),
            replaces: None,
            body: Some(QUOTE.into()),
            attachment: None,
        },
        pdf: None,
        verified: String::new(),
        source_hash: format!("test-{bank}"),
        verified_hash: String::new(),
        supplied: Some(extraction(QUOTE)),
    }
}

#[test]
fn denies_unverified_quotes_and_missing_policy() {
    let mut source = source("BCB");
    assert!(
        source
            .validate(extraction("Never printed in the source."))
            .is_err()
    );
    source.doc.body = None;
    source.doc.attachment = Some(rules::Attachment {
        id: source.doc.id.clone(),
        name: "synthetic.pdf".into(),
        content_type: "application/pdf".into(),
        url: "/unused".into(),
    });
    assert!(source.validate(extraction(QUOTE)).is_err());
    source.verified = QUOTE.into();
    assert!(source.validate(extraction(QUOTE)).is_ok());
    let mut book = RuleBook::new();
    let mut missing_ancestor = source.validate(extraction(QUOTE)).unwrap().meta().clone();
    missing_ancestor.replaces = Some("SYNTH-MISSING".into());
    source.doc.replaces = missing_ancestor.replaces;
    assert!(
        book.insert(None, source.validate(extraction(QUOTE)).unwrap())
            .is_err()
    );
    let at = DateTime::parse_from_rfc3339("2001-02-03T04:05:06+06:00").unwrap();
    assert!(check_coverage(&book, at).is_err());
    assert!(Mode::parse("paid").is_err());
}

#[tokio::test]
#[ignore = "requires a disposable empty Postgres database via R18_TEST_DATABASE_URL"]
async fn restart_after_partial_publish_keeps_guard_closed_and_spends_zero() {
    let url = env::var("R18_TEST_DATABASE_URL").expect("disposable fixture database URL");
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(5)
        .connect(&url)
        .await
        .expect("connect to fixture database");
    sqlx::migrate!()
        .run(&pool)
        .await
        .expect("run fixture migrations");
    let ledger = "SELECT COALESCE(jsonb_agg(to_jsonb(s) ORDER BY kind, bucket, subject), '[]'::jsonb) FROM ai_spend s";
    let spend_after_migrations: Value = sqlx::query_scalar(ledger).fetch_one(&pool).await.unwrap();
    let city = |label: &str| {
        CityClient::new(
            pool.clone(),
            CitySource {
                city_url: "http://127.0.0.1:1".into(),
                city_instance: label.into(),
            },
            "test-only-placeholder",
        )
        .unwrap()
    };
    let original = city("synthetic-original");
    let cache = Cache::new(pool.clone());
    let mut sources: Vec<_> = BANKS.into_iter().map(source).collect();
    let mut first = &mut sources[0];
    first.supplied = None;
    sqlx::query("INSERT INTO hydration_attempts(source_hash) VALUES ($1)")
        .bind(&first.source_hash)
        .execute(&pool)
        .await
        .unwrap();
    assert!(draft(&pool, &cache, first).await.is_err());
    // A crash after the durable attempt but before the response is recovered offline.
    first.supplied = Some(extraction(QUOTE));
    assert!(draft(&pool, &cache, first).await.unwrap().is_some());
    first = &mut sources[1];
    first.supplied = None;
    sqlx::query(
        "INSERT INTO hydration_attempts(source_hash,extraction,cost_microusd) VALUES ($1,$2,0)",
    )
    .bind(&first.source_hash)
    .bind(Json(extraction(QUOTE)))
    .execute(&pool)
    .await
    .unwrap();
    assert!(draft(&pool, &cache, first).await.unwrap().is_some());
    let mut cards = Vec::new();
    for source in &sources {
        cards.push((source, draft(&pool, &cache, source).await.unwrap().unwrap()));
    }
    let root = PathBuf::from(env::var_os("R18_TEST_FIXTURES").unwrap())
        .canonicalize()
        .unwrap();
    let mut docs: Vec<_> = sources
        .iter()
        .map(|src| {
            json!({
                "id": src.doc.id, "issuer": src.doc.issuer, "title": src.doc.title,
                "body": src.doc.body, "issued": src.doc.issued, "effective": src.doc.effective
            })
        })
        .collect();
    docs.push(json!({
        "id":"SYNTH-PDF", "issuer":"CITY", "title":"Synthetic notice", "body":null,
        "issued":"2001-01-01", "effective":"2001-01-02", "attachment":{
            "id":"SYNTH-PDF", "name":"sample.pdf", "content_type":"application/pdf", "url":"/unused"
        }
    }));
    std::fs::create_dir(root.join("pdf")).unwrap();
    input::write(&root, "pdf/5.pdf", PDF.as_bytes()).unwrap();
    let write_json = |name, data: &Value| {
        input::write(&root, name, &serde_json::to_vec(data).unwrap()).unwrap();
    };
    write_json("catalog.json", &json!(docs));
    write_json("rule.json", &json!(extraction(QUOTE)));
    let (_, _, catalog_hash) = input::catalog(&root).unwrap();
    let time = "2001-02-03T04:05:06+06:00";
    let review = json!({
        "city_time": time,
        "approved_catalog": catalog_hash,
        "rules": sources.iter().map(|src| json!({
            "id": src.doc.id, "extraction": "rule.json"
        })).collect::<Vec<_>>(),
    });
    write_json("review.json", &review);
    process(&original, &pool, &root, Mode::DryRun, true, (None, None))
        .await
        .unwrap();
    assert!(!root.join("staged.json").exists());
    assert_eq!(row_count(&pool, "SELECT count(*) FROM rule_cards").await, 0);
    write_json(
        "rule.json",
        &json!(extraction("Never printed in the source.")),
    );
    assert!(
        process(&original, &pool, &root, Mode::Stage, false, (None, None))
            .await
            .is_err()
    );
    write_json("rule.json", &json!(extraction(QUOTE)));
    process(&original, &pool, &root, Mode::Stage, false, (None, None))
        .await
        .unwrap();
    let package = digest(&input::json::<Value>(&root, "staged.json").unwrap()).unwrap();
    assert!(
        process(
            &original,
            &pool,
            &root,
            Mode::Approve,
            true,
            (Some("wrong"), None)
        )
        .await
        .is_err()
    );
    let at = DateTime::parse_from_rfc3339(time).unwrap();
    assert!(!ready(&original, &pool).await.unwrap());
    assert!(!reuse_configured_catalog(&original, &pool).await.unwrap());
    assert!(
        activate(
            &original,
            &pool,
            &cache,
            (&package, &catalog_hash),
            at,
            &cards,
            &[json!(1)]
        )
        .await
        .is_err()
    );
    assert!(!ready(&original, &pool).await.unwrap());
    assert_eq!(
        row_count(&pool, "SELECT count(*) FROM rule_cards WHERE scope=''").await,
        5
    );
    assert!(
        activate(
            &original,
            &pool,
            &cache,
            (&"b".repeat(64), &catalog_hash),
            at,
            &cards,
            &docs
        )
        .await
        .is_err()
    );
    let reopened = city("synthetic-original");
    for _ in 0..2 {
        process(
            &reopened,
            &pool,
            &root,
            Mode::Approve,
            true,
            (Some(&package), None),
        )
        .await
        .unwrap();
        assert!(ready(&reopened, &pool).await.unwrap());
    }
    let other = city("not-reviewed");
    assert!(!ready(&other, &pool).await.unwrap());
    assert!(
        process(
            &other,
            &pool,
            &root,
            Mode::Approve,
            false,
            (Some(&package), None)
        )
        .await
        .is_err()
    );
    assert!(
        reuse_after_snapshot(&other, &pool, &"0".repeat(64))
            .await
            .is_err()
    );
    assert!(!ready(&other, &pool).await.unwrap());
    let (replacement, server) = loopback_city(&pool, docs).await;
    assert!(reuse_configured_catalog(&replacement, &pool).await.unwrap());
    assert!(ready(&replacement, &pool).await.unwrap());
    server.abort();
    assert!(reuse_configured_catalog(&replacement, &pool).await.unwrap());
    assert!(!ready(&original, &pool).await.unwrap());
    assert_eq!(
        row_count(&pool, "SELECT count(*) FROM rule_cards WHERE scope=''").await,
        5
    );
    assert_eq!(
        row_count(&pool, "SELECT count(*) FROM portal_documents").await,
        6
    );
    assert_eq!(
        row_count(&pool, "SELECT count(*) FROM hydration_attempts").await,
        2
    );
    let run: i64 = sqlx::query_scalar(
        "INSERT INTO city_runs(city_url,city_instance,external_run_id)
         VALUES ('http://127.0.0.1:1','synthetic','fixture') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    cache
        .store(Some(&run.to_string()), &sources[0].doc, None, &cards[0].1)
        .await
        .unwrap();
    let changed_quote = "A permanent freeze requires a recorded trace.";
    let mut revised: Vec<Value> = input::json(&root, "catalog.json").unwrap();
    revised[0]["body"] = json!(changed_quote);
    revised.pop();
    revised.push(json!({
        "id":"SYNTH-NEW-PDF", "issuer":"BCB", "title":"Synthetic replacement notice", "body":null,
        "issued":"2001-01-01", "effective":"2001-01-02", "attachment":{
            "id":"SYNTH-NEW-PDF", "name":"sample.pdf", "content_type":"application/pdf", "url":"/unused"
        }
    }));
    input::write(&root, "pdf/5.pdf", b"%PDF-synthetic-new-pdf").unwrap();
    input::write(&root, "proof.txt", QUOTE.as_bytes()).unwrap();
    write_json("catalog.json", &json!(revised));
    let (_, _, revised_catalog) = input::catalog(&root).unwrap();
    let mut revised_review = review;
    revised_review["approved_catalog"] = json!(revised_catalog);
    for row in revised_review["rules"].as_array_mut().unwrap() {
        row.as_object_mut().unwrap().remove("extraction");
    }
    revised_review["rules"].as_array_mut().unwrap().push(json!({
        "id":"SYNTH-NEW-PDF", "verified_pdf_text":"proof.txt"
    }));
    write_json("review.json", &revised_review);
    assert_eq!(
        process(&replacement, &pool, &root, Mode::Stage, true, (None, None)).await,
        Err("activation already started; paid extraction disabled")
    );
    assert_eq!(
        process(
            &replacement,
            &pool,
            &root,
            Mode::Stage,
            true,
            (None, Some("incorrect"))
        )
        .await,
        Err("replacement digest does not match the active catalog")
    );
    write_json("rule.json", &json!(extraction(changed_quote)));
    write_json("notice.json", &json!({"kind":"OTHER"}));
    revised_review["rules"][0]["extraction"] = json!("rule.json");
    revised_review["rules"][5]["extraction"] = json!("notice.json");
    write_json("review.json", &revised_review);
    // The other four cards have no extraction file and must hit the content cache.
    process(
        &replacement,
        &pool,
        &root,
        Mode::Stage,
        false,
        (None, Some(&package)),
    )
    .await
    .unwrap();
    let revised_package = digest(&input::json::<Value>(&root, "staged.json").unwrap()).unwrap();
    let basis_quote = |book: RuleBook| book.at("fixture", BANKS[0], at).permanent.unwrap().quote;
    assert_eq!(basis_quote(cache.base_book().await.unwrap()), QUOTE);
    assert_eq!(
        process(
            &replacement,
            &pool,
            &root,
            Mode::Approve,
            false,
            (Some(&revised_package), None)
        )
        .await,
        Err("another package owns base activation; use a fresh approved database")
    );
    let approve = || {
        process(
            &replacement,
            &pool,
            &root,
            Mode::Approve,
            false,
            (Some(&revised_package), Some(&package)),
        )
    };
    assert_eq!(
        approve().await,
        Err("catalog replacement requires all runs to be ended and drained")
    );
    sqlx::query("UPDATE city_runs SET ended_at=now() WHERE id=$1")
        .bind(run)
        .execute(&pool)
        .await
        .unwrap();
    // Fault late in the transaction, after both catalog tables have been modified.
    sqlx::query("ALTER TABLE portal_documents ADD CONSTRAINT synthetic_original_only CHECK (body IS DISTINCT FROM 'A permanent freeze requires a recorded trace.')")
        .execute(&pool).await.unwrap();
    assert_eq!(
        approve().await,
        Err("cannot publish replacement portal catalog")
    );
    assert!(ready(&replacement, &pool).await.unwrap());
    assert_eq!(basis_quote(cache.base_book().await.unwrap()), QUOTE);
    assert_eq!(
        row_count(&pool, "SELECT count(*) FROM portal_documents").await,
        6
    );
    sqlx::query("ALTER TABLE portal_documents DROP CONSTRAINT synthetic_original_only")
        .execute(&pool)
        .await
        .unwrap();
    approve().await.unwrap();
    assert_eq!(basis_quote(cache.base_book().await.unwrap()), changed_quote);
    assert_eq!(
        row_count(
            &pool,
            "SELECT count(*) FROM portal_documents WHERE id='SYNTH-PDF'"
        )
        .await,
        0
    );
    assert_eq!(
        row_count(
            &pool,
            "SELECT count(*) FROM portal_documents WHERE id='SYNTH-NEW-PDF'"
        )
        .await,
        1
    );
    assert_eq!(
        row_count(&pool, "SELECT count(*) FROM rule_cards WHERE scope<>''").await,
        1
    );
    assert!(ready(&replacement, &pool).await.unwrap());
    let active: String =
        sqlx::query_scalar("SELECT digest FROM hydration_activation WHERE singleton")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(active, revised_package);
    let spend_after_hydration: Value = sqlx::query_scalar(ledger).fetch_one(&pool).await.unwrap();
    assert_eq!(spend_after_hydration, spend_after_migrations);
}

async fn row_count(pool: &PgPool, query: &'static str) -> i64 {
    sqlx::query_scalar(query).fetch_one(pool).await.unwrap()
}

async fn loopback_city(
    pool: &PgPool,
    mut docs: Vec<Value>,
) -> (CityClient, tokio::task::JoinHandle<()>) {
    use axum::{Json, Router, extract::Query, routing::get};
    use std::collections::HashMap;
    docs.reverse();
    let app = Router::new()
        .route(
            "/v1/documents",
            get(move |Query(q): Query<HashMap<String, usize>>| {
                let offset = q["offset"];
                let total = docs.len();
                let end = (offset + 3).min(total);
                let page = json!({
                    "documents": &docs[offset..end], "limit": 3, "total": total,
                    "offset": offset, "next": (end < total).then_some("/synthetic-page")
                });
                async move { Json(page) }
            }),
        )
        .route("/v1/documents/SYNTH-PDF/file", get(|| async { PDF }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let city = CityClient::new(
        pool.clone(),
        CitySource {
            city_url: format!("http://{}", listener.local_addr().unwrap()),
            city_instance: "synthetic-loopback".into(),
        },
        "test-only-placeholder",
    )
    .unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (city, server)
}
