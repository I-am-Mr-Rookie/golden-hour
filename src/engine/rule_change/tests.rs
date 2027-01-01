use super::*;
use crate::rules::{Document, Extraction, validate};
use sqlx::PgPool;

fn reading(clause: Value, quote: &str) -> RuleCard {
    let doc = Document {
        id: "fixture-circular".into(), issuer: "NEON".into(), title: "Invented test circular".into(),
        issued: "2040-01-12".into(), effective: "2040-01-13".into(), replaces: None,
        body: Some("Trace and statement required. The amount limit is 72. Trace and statement required for a freeze.".into()),
        attachment: None,
    };
    let out: Extraction = serde_json::from_value(
        json!({"kind":"CIRCULAR", "permanent":{"quote":quote,"rule":clause}}),
    )
    .unwrap();
    validate(&doc, "", out).unwrap()
}

fn clause() -> Value {
    json!({"evidence":["TRACE","STATEMENT"],"additional":[],"request_limit":null,
           "split":"NOT_STATED","minutes":null,"renewable":false})
}

#[test]
fn two_readings_agree_on_rules_not_quote_or_evidence_order() {
    let first = reading(clause(), "Trace and statement required.");
    let mut same = clause();
    same["evidence"] = json!(["STATEMENT", "TRACE"]);
    let second = reading(same, "Trace and statement required for a freeze.");
    assert!(agreement(&first, &second));
    let mut different = clause();
    different["request_limit"] = json!(72);
    let conflict = reading(different, "The amount limit is 72.");
    assert!(!agreement(&first, &conflict));
}

#[tokio::test]
async fn failed_check_then_two_valid_reads_and_no_fourth_attempt() {
    let source = "Trace and statement required for a freeze.";
    let good = reading(clause(), "Trace and statement required.");
    let reads = std::cell::RefCell::new(
        vec![
            Err(ReadError::disagreement()),
            Ok(good.clone()),
            Ok(good.clone()),
        ]
        .into_iter(),
    );
    let (card, audit) = agreed_read(source, |tier, feedback| {
        let i = reads.borrow().len();
        assert_eq!(matches!(tier, ModelTier::Strong), i == 1);
        assert_eq!(feedback.is_some(), i == 2);
        std::future::ready(reads.borrow_mut().next().unwrap().map(|card| (card, None)))
    })
    .await;
    assert_eq!(card.unwrap(), good);
    assert_eq!(audit.len(), 3);

    let calls = std::cell::Cell::new(0);
    let (card, audit) = agreed_read(source, |_, _| {
        calls.set(calls.get() + 1);
        std::future::ready(if calls.get() == 2 {
            Ok((good.clone(), None))
        } else {
            Err(ReadError::disagreement())
        })
    })
    .await;
    assert!(card.is_err());
    assert_eq!(audit.len(), 4);
    assert_eq!(calls.get(), 4);
}

#[tokio::test]
async fn empty_small_reads_retry_with_feedback_and_two_strong_reads_agree() {
    let missing = "document mentions bank actions but extracted no actionable clause";
    for source in [
        "পর্যালোচনায় থাকা ফ্রিজ নিশ্চিত করতে ট্রেস ও অভিযোগকারীর বক্তব্য লাগবে।",
        "Confirm earlier freezes with a trace and a statement.",
    ] {
        let doc: Document = serde_json::from_value(json!({
            "id":"fixture-replacement", "issuer":"NEON", "title":"Fixture circular",
            "issued":"2040-01-12", "effective":"2040-01-13", "body":source,
        }))
        .unwrap();
        let empty = empty_read(&doc);
        let actionable = validate(
            &doc,
            "",
            serde_json::from_value(json!({
                "kind":"CIRCULAR", "confirm":{"quote":source,"rule":{
                    "evidence":["TRACE","STATEMENT"],"additional":[],"before_expiry":false
                }}
            }))
            .unwrap(),
        )
        .unwrap();
        let mut calls = 0;
        let (result, audit) = agreed_read(source, |tier, feedback| {
            calls += 1;
            assert_eq!(matches!(tier, ModelTier::Strong), calls >= 3);
            assert_eq!(
                feedback.as_ref().map(ReadError::reason),
                [None, Some(missing), Some(missing), None][calls - 1],
            );
            let card = if calls <= 2 { &empty } else { &actionable };
            std::future::ready(Ok((card.clone(), None)))
        })
        .await;

        assert_eq!(result.unwrap(), actionable);
        assert_eq!(calls, 4);
        assert_eq!(audit.len(), 4);
        assert_eq!(audit[0]["reason"], missing);
        assert_eq!(audit[1]["reason"], missing);
    }
}

#[tokio::test]
async fn matching_notice_reads_fail_without_escalating() {
    let source = "The previous circular is withdrawn as of the date of this notice.";
    let doc: Document = serde_json::from_value(json!({
        "id":"fixture-notice", "issuer":"NEON", "title":"Fixture notice",
        "issued":"2040-01-12", "effective":"2040-01-13", "body":source,
    }))
    .unwrap();
    let empty = empty_read(&doc);
    let (result, audit) = agreed_read(source, |tier, feedback| {
        assert!(matches!(tier, ModelTier::Small));
        assert!(feedback.is_none());
        std::future::ready(Ok((empty.clone(), None)))
    })
    .await;
    assert_eq!(
        result.unwrap_err(),
        "The new document does not authorize any bank action."
    );
    assert_eq!(audit.len(), 2);
}

fn empty_read(doc: &Document) -> RuleCard {
    validate(
        doc,
        "",
        serde_json::from_value(json!({"kind":"CIRCULAR"})).unwrap(),
    )
    .unwrap()
}

#[tokio::test]
async fn bangla_multi_bullet_circular_recovers_via_precise_retry_feedback() {
    let body = concat!(
        "# সার্কুলার ১২: অভিযোগকারীর বক্তব্য বাধ্যতামূলক\n\n",
        "এখন থেকেই কার্যকর। **DW-C11 বাতিল করা হলো।**\n\n",
        "১. প্রতিটি ফ্রিজের অনুরোধে এখন **trace** এবং **অভিযোগকারীর বক্তব্য**, দুটোই লাগবে।\n\n",
        "২. সীমা আগের মতোই আছে। এক অনুরোধে সর্বোচ্চ **50,000 Tk**।\n\n",
        "৩. DW-C11 অনুযায়ী করা সব ফ্রিজ এখন **পর্যালোচনায়**। প্রতিটি ফ্রিজ নতুন প্রমাণসহ আবার **confirm** করতে হবে। আজ রাতে confirm না করলে ফ্রিজ তুলে নেওয়া হবে।\n\n",
        "৪. ভিত্তি হিসেবে **DW-C12** লিখুন।"
    );
    let doc: Document = serde_json::from_value(json!({
        "id": "DW-C12",
        "issuer": "DOEL",
        "title": "সার্কুলার ১২: অভিযোগকারীর বক্তব্য বাধ্যতামূলক",
        "issued": "2027-01-01",
        "effective": "2027-01-01",
        "replaces": "DW-C11",
        "body": body,
    }))
    .unwrap();
    let bullet1 = "১. প্রতিটি ফ্রিজের অনুরোধে এখন **trace** এবং **অভিযোগকারীর বক্তব্য**, দুটোই লাগবে।";
    let bullets12 = concat!(
        "১. প্রতিটি ফ্রিজের অনুরোধে এখন **trace** এবং **অভিযোগকারীর বক্তব্য**, দুটোই লাগবে।\n\n",
        "২. সীমা আগের মতোই আছে। এক অনুরোধে সর্বোচ্চ **50,000 Tk**।"
    );
    let bullet3 = "৩. DW-C11 অনুযায়ী করা সব ফ্রিজ এখন **পর্যালোচনায়**। প্রতিটি ফ্রিজ নতুন প্রমাণসহ আবার **confirm** করতে হবে। আজ রাতে confirm না করলে ফ্রিজ তুলে নেওয়া হবে।";

    let first_pass_bad: Extraction = serde_json::from_value(json!({
        "kind": "CIRCULAR",
        "permanent": {
            "quote": bullet1,
            "rule": {
                "evidence": ["TRACE", "STATEMENT"],
                "additional": [],
                "request_limit": 50000,
                "split": "NOT_STATED",
                "minutes": null,
                "renewable": false
            }
        },
        "confirm": {
            "quote": bullet3,
            "rule": {
                "evidence": [],
                "additional": [],
                "before_expiry": false
            }
        }
    }))
    .unwrap();
    let grounded: Extraction = serde_json::from_value(json!({
        "kind": "CIRCULAR",
        "permanent": {
            "quote": bullets12,
            "rule": {
                "evidence": ["TRACE", "STATEMENT"],
                "additional": [],
                "request_limit": 50000,
                "split": "NOT_STATED",
                "minutes": null,
                "renewable": false
            }
        }
    }))
    .unwrap();

    let mut calls = 0;
    let (result, audit) = agreed_read(body, |tier, feedback| {
        calls += 1;
        let out = match calls {
            1 => {
                assert!(matches!(tier, ModelTier::Small));
                assert!(feedback.is_none());
                validate(&doc, "", first_pass_bad.clone())
                    .map(|card| (card, None))
                    .map_err(ReadError::from)
            }
            2 => {
                assert!(matches!(tier, ModelTier::Small));
                let reason = feedback.expect("precise retry feedback").reason().to_owned();
                assert!(
                    reason.contains("permanent.quote")
                        && reason.contains("50000")
                        && reason.contains("confirm.rule.evidence"),
                    "unexpected retry feedback: {reason}"
                );
                validate(&doc, "", grounded.clone())
                    .map(|card| (card, None))
                    .map_err(ReadError::from)
            }
            3 => {
                assert!(matches!(tier, ModelTier::Strong));
                assert!(feedback.is_none());
                validate(&doc, "", grounded.clone())
                    .map(|card| (card, None))
                    .map_err(ReadError::from)
            }
            _ => panic!("unexpected fourth read"),
        };
        std::future::ready(out)
    })
    .await;

    let card = result.unwrap();
    assert_eq!(card.extraction().permanent.as_ref().unwrap().rule.request_limit, Some(50000));
    assert!(card.extraction().confirm.is_none());
    assert_eq!(audit.len(), 3);
}

#[tokio::test]
async fn second_circular_recovers_and_unclear_circular_stays_blocked() {
    // Second multi-bullet circular in English with separate limit clause.
    let english = concat!(
        "1. Every freeze requires a trace and account check.\n\n",
        "2. Maximum per request is 75,000 Tk."
    );
    let english_doc: Document = serde_json::from_value(json!({
        "id": "OH-C9",
        "issuer": "OHB",
        "title": "Circular 9",
        "issued": "2026-08-01",
        "effective": "2026-08-02",
        "body": english,
    }))
    .unwrap();
    let bad_first: Extraction = serde_json::from_value(json!({
        "kind": "CIRCULAR",
        "permanent": {
            "quote": "1. Every freeze requires a trace and account check.",
            "rule": {
                "evidence": ["TRACE", "ACCOUNT_CHECK"],
                "additional": [],
                "request_limit": 75000,
                "split": "NOT_STATED",
                "minutes": null,
                "renewable": false
            }
        }
    }))
    .unwrap();
    let fixed: Extraction = serde_json::from_value(json!({
        "kind": "CIRCULAR",
        "permanent": {
            "quote": english,
            "rule": {
                "evidence": ["TRACE", "ACCOUNT_CHECK"],
                "additional": [],
                "request_limit": 75000,
                "split": "NOT_STATED",
                "minutes": null,
                "renewable": false
            }
        }
    }))
    .unwrap();
    let mut calls = 0;
    let (result, _) = agreed_read(english, |_, feedback| {
        calls += 1;
        let out = if calls == 1 {
            validate(&english_doc, "", bad_first.clone())
        } else {
            if calls == 2 {
                let reason = feedback.expect("retry feedback").reason().to_owned();
                assert!(reason.contains("permanent.quote") && reason.contains("75000"));
            }
            validate(&english_doc, "", fixed.clone())
        };
        std::future::ready(out.map(|card| (card, None)).map_err(ReadError::from))
    })
    .await;
    assert_eq!(
        result.unwrap().extraction().permanent.as_ref().unwrap().rule.request_limit,
        Some(75000)
    );

    // Truly unclear circular (mentions confirm without named evidence and has no grounded freeze) stays blocked.
    let unclear = "Existing freezes must be confirmed tonight with fresh supporting material.";
    let unclear_doc: Document = serde_json::from_value(json!({
        "id": "SK-C4",
        "issuer": "SKY",
        "title": "Unclear review circular",
        "issued": "2026-09-01",
        "effective": "2026-09-01",
        "body": unclear,
    }))
    .unwrap();
    let empty = empty_read(&unclear_doc);
    let empty_confirm: Extraction = serde_json::from_value(json!({
        "kind": "CIRCULAR",
        "confirm": {
            "quote": unclear,
            "rule": {
                "evidence": [],
                "additional": [],
                "before_expiry": false
            }
        }
    }))
    .unwrap();
    let mut unclear_calls = 0;
    let (blocked, audit) = agreed_read(unclear, |_, _| {
        unclear_calls += 1;
        let out = if unclear_calls == 1 {
            validate(&unclear_doc, "", empty_confirm.clone())
                .map(|card| (card, None))
                .map_err(ReadError::from)
        } else {
            Ok((empty.clone(), None))
        };
        std::future::ready(out)
    })
    .await;
    assert!(blocked.is_err());
    assert_eq!(audit.len(), 4);
}

#[ignore = "requires disposable PostgreSQL"]
#[sqlx::test(migrations = "./migrations")]
async fn rule_change_queues_without_reader_and_reloads_pdf_card_for_review(pool: PgPool) {
    use crate::{intake::Source, rules::Cache};
    let router = axum::Router::new()
        .route(
            "/v1/runs/synthetic-run/files/new-circular",
            axum::routing::get(|| async { "%PDF-synthetic" }),
        )
        .route(
            "/v1/runs/synthetic-run/accounts/fixture-account",
            axum::routing::get(|| async {
                axum::Json(
                    json!({"account_id":"fixture-account","bank":"NEON","type":"PERSONAL",
            "opened":"2039-10-01","monthly":[],"view":"FULL","customer_id":"fixture-owner",
            "owner":"Fixture owner","phone":"","balance":44,"freezes":[{"freeze_id":"fixture-freeze",
            "account_id":"fixture-account","amount":12,"kind":"PERMANENT","basis":"old-manual","status":"UNDER_REVIEW"}]}),
                )
            }),
        )
        .route(
            "/v1/runs/synthetic-run/freezes/fixture-freeze",
            axum::routing::get(|| async {
                axum::Json(
                    json!({"freeze_id":"fixture-freeze","account_id":"fixture-account","amount":12,
            "kind":"PERMANENT","basis":"old-manual","status":"UNDER_REVIEW"}),
                )
            }),
        );
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", socket.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(socket, router).await.unwrap() });
    let id: i64 = sqlx::query_scalar("INSERT INTO city_runs(city_url,city_instance,external_run_id) VALUES($1,'local','synthetic-run') RETURNING id")
        .bind(&origin).fetch_one(&pool).await.unwrap();
    let city = CityClient::new(
        pool.clone(),
        Source {
            city_url: origin,
            city_instance: "local".into(),
        },
        "synthetic-secret",
    )
    .unwrap();
    let run = city.bind_run(id, "synthetic-run".into());
    let engine = Engine::new(pool.clone(), None);
    let at = parse_time("2040-01-18T00:00:00Z").unwrap();
    let clock = Clock::fixture(at, at + chrono::TimeDelta::minutes(30), false);
    for path in [
        "https://elsewhere.invalid/v1/documents/new-circular/file",
        "/v1/runs/other/files/new-circular",
        "/v1/runs/synthetic-run/files/new-circular?query=1",
        "/v1/documents/other/file",
    ] {
        assert!(matches!(
            run.rule_attachment("new-circular", path).await,
            Err(Error::InvalidPath)
        ));
    }
    let path = "/v1/runs/synthetic-run/files/new-circular";
    let old: Document = serde_json::from_value(
        json!({"id":"old-manual","issuer":"NEON","title":"Fixture manual",
        "issued":"2040-01-01","effective":"2040-01-02","body":"Trace and statement required."}),
    )
    .unwrap();
    let extraction: Extraction = serde_json::from_value(json!({"kind":"MANUAL", "permanent":{
        "quote":"Trace and statement required.","rule":clause()}}))
    .unwrap();
    let cache = Cache::new(pool.clone());
    cache
        .store(
            None,
            &old,
            None,
            &validate(&old, "", extraction.clone()).unwrap(),
        )
        .await
        .unwrap();
    let new = json!({"id":"new-circular","issuer":"NEON","title":"Fixture circular","issued":"2040-01-04",
        "effective":"2040-01-05","replaces":"old-manual","body":null,
        "attachment":{"id":"new-circular","name":"fiction.pdf","content_type":"application/pdf","url":path}});
    let change = json!({"at":at.to_rfc3339(),"bank":"NEON","document":new,"withdrawn":"old-manual","freezes_under_review":["fixture-freeze"]});
    let case = crate::engine::Case::decode(json!({
        "id":"fixture-case", "city_case":"fixture-case", "opened_n":1, "bank":"NEON",
        "customer":"fixture-owner", "message":"fixture-message", "language":"en", "intent":"theft",
        "source_accounts":[],"reference":null,"root":null,"receiver":null,"amount_claim":null,
        "claim_time":null,"claim_recipient":null,"release_account":null,"evidence":[],"closed":true,
        "assessments":[{"bank":"NEON","account":"fixture-account","key":"fixture-assessment",
            "tier":"INVOLVED","model_involved":true,"independent_signals":1}],
        "record":{"banks":["NEON"],"steps":[],"money":[{"to_bank":"NEON","to":"fixture-account","ref":"fixture-transfer"}],
            "freezes":[{"id":"fixture-freeze","bank":"NEON","account":"fixture-account","amount":12,
                "kind":"PERMANENT","basis":"old-manual","status":"ACTIVE","at":"2040-01-17T23:59:00Z"}]}
    })).unwrap();
    case.save(&run, false).await.unwrap();
    sqlx::query("INSERT INTO city_events(run_id,n,kind,payload) VALUES($1,1,'RULE_CHANGE',$2)")
        .bind(id)
        .bind(&change)
        .execute(&pool)
        .await
        .unwrap();
    assert!(engine.policies.at(&run, "NEON", at).await.unwrap().blocked);
    sqlx::query("UPDATE city_runs SET replay_cursor=1 WHERE id=$1")
        .bind(id)
        .execute(&pool)
        .await
        .unwrap();
    engine
        .event(&run, 1, "RULE_CHANGE", &change, Some(&clock))
        .await
        .unwrap();
    engine
        .event(&run, 1, "RULE_CHANGE", &change, Some(&clock))
        .await
        .unwrap();
    let pending: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM engine_rule_reads WHERE run_id=$1 AND status='pending'",
    )
    .bind(id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(pending, 1);
    engine.read_next_rule(&city).await.unwrap(); // No processing until the event was acknowledged by the case worker.
    sqlx::query("UPDATE city_events SET processed_at=now() WHERE run_id=$1")
        .bind(id)
        .execute(&pool)
        .await
        .unwrap();
    engine.read_next_rule(&city).await.unwrap();
    let reason: String = sqlx::query_scalar(
        "SELECT reason FROM engine_rule_reads WHERE run_id=$1 AND status='failed'",
    )
    .bind(id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(reason, "Rule document reader is not configured.");
    assert!(engine.policies.at(&run, "NEON", at).await.unwrap().blocked);
    let document: Document = serde_json::from_value(change["document"].clone()).unwrap();
    let bytes = run.rule_attachment("new-circular", path).await.unwrap();
    let mut new_extraction = serde_json::to_value(extraction).unwrap();
    new_extraction["confirm"] = json!({"quote":"Confirm by checking the account.","rule":{
        "evidence":["ACCOUNT_CHECK"],"additional":[],"before_expiry":false}});
    let new_card = validate(
        &document,
        "Trace and statement required. Confirm by checking the account.",
        serde_json::from_value(new_extraction).unwrap(),
    )
    .unwrap();
    cache
        .store(Some(&id.to_string()), &document, Some(&bytes), &new_card)
        .await
        .unwrap();
    // Storing a PDF alone does not make it live. The job has to publish agreement.
    assert!(engine.policies.at(&run, "NEON", at).await.unwrap().blocked);
    sqlx::query("UPDATE engine_rule_reads SET status='ready',reason='Test verified replacement.' WHERE run_id=$1")
        .bind(id)
        .execute(&pool)
        .await
        .unwrap();
    engine.report_rule_changes(&run, &clock).await.unwrap();
    engine.report_rule_changes(&run, &clock).await.unwrap();
    let reviewed: Vec<Value> =
        sqlx::query_scalar("SELECT request FROM engine_actions WHERE case_id='fixture-case'")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(reviewed.len(), 1);
    assert_eq!(reviewed[0]["type"], "CONFIRM_FREEZE");
    assert_eq!(reviewed[0]["basis"], "new-circular");
    sqlx::query("INSERT INTO engine_actions(case_id,purpose,bank,request,state,city_action)
        VALUES('fixture-case','delayed-freeze','NEON',$1,'pending','fixture-late-action')")
        .bind(json!({"type":"REQUEST_FREEZE","account_id":"fixture-account","amount":12,"basis":"old-manual"}))
        .execute(&pool).await.unwrap();
    engine
        .action_event(
            &run,
            2,
            &json!({"action_id":"fixture-late-action","at":at.to_rfc3339(),
        "result":{"status":"ACCEPTED","kind":"PERMANENT","freeze_id":"fixture-freeze"}}),
        )
        .await
        .unwrap();
    let freeze_status: String = sqlx::query_scalar(
        "SELECT record#>>'{freezes,0,status}' FROM case_records WHERE id='fixture-case'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(freeze_status, "UNDER_REVIEW");
    let steps: Value =
        sqlx::query_scalar("SELECT record->'steps' FROM case_records WHERE id='fixture-case'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        steps
            .as_array()
            .unwrap()
            .iter()
            .filter(|step| step["result"] == "VERIFIED")
            .count(),
        1
    );
    server.abort();
    let after_restart = crate::engine::policies::Policies::new(pool);
    let rule = after_restart.at(&run, "NEON", at).await.unwrap();
    assert!(!rule.blocked);
    assert_eq!(rule.permanent.unwrap().basis, "new-circular");
}
