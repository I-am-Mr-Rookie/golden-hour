    let before = key().await.unwrap();
    let mut sample = Value::Null;
    for _ in 0..100 {
        if let Ok(text) = std::fs::read_to_string(&capture) {
            let value: Value = serde_json::from_str(&text).unwrap();
            if value["key"] == before { sample = value; break; }
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(sample.is_object(), "missing matching sanitized capture");
    let tested = async |port: &str, route: &str, body: &Value| {
        client.post(format!("http://127.0.0.1:{port}/{route}")).json(body)
            .timeout(Duration::from_secs(20)).send().await.unwrap().error_for_status().unwrap()
            .json::<Value>().await.unwrap()
    };
    sample["id"] = json!(id);
    let decision_port = std::env::var("PROOF_DECISION_PORT").unwrap();
    let saved = std::env::var_os("PROOF_R6_REPLAY").map(|path| {
        let rows: Vec<Value> = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        rows.into_iter().find(|row| row["id"] == id).expect("missing saved R6 decision")
    });
    let decision = if let Some(row) = &saved {
        let result = &row["decision"];
        // This saved cohort contained no decided verdict that needs revalidating citations.
        assert!(matches!(result["validation"].as_str(), Some("WITHHELD_UNCERTAIN" | "WITHHELD_UNAVAILABLE")));
        result.clone()
    } else {
        tested(&decision_port, "judge", &sample).await
    };
    let route = tested(&decision_port, "followup", &json!({
        "tier":sample["tier"], "eligible":sample["eligible"], "decision":decision,
        "normal_followup":sample["normal_followup"],
    })).await;
    let prior_sol = saved.as_ref().and_then(|row| row.get("sol")).filter(|s| !s.is_null());
    let sol = if route["ask"] == true {
        if let Some(previous) = prior_sol {
            previous.clone()
        } else {
            sample["fallback"] = json!(decision["provider_unavailable"] == true);
            tested(&std::env::var("PROOF_SOL_PORT").unwrap(), "judge", &sample).await
        }
    } else { Value::Null };
    if sample["eligible"] == true {
        let mut tx = lock_run(&pool).await;
        for (kind, result) in [("decision", &decision), ("sol", &sol)] {
            if result.is_null() { continue; }
            sqlx::query("INSERT INTO engine_judgments(case_id,evidence_key,bank,requested_at,result)
                SELECT id,$1,'BCB',$2,$3 FROM engine_cases")
                .bind(format!("{kind}:{before}")).bind(CITY_NOW).bind(result)
                .execute(&mut *tx).await.unwrap();
        }
        sqlx::query("UPDATE engine_cases SET dirty=true").execute(&mut *tx).await.unwrap();
        tx.commit().await.unwrap();
        within(|| async {
            sqlx::query_scalar::<_, bool>("SELECT NOT dirty AND EXISTS (
                SELECT 1 FROM jsonb_array_elements(state->'record'->'steps') step WHERE step->>'key'=$1) FROM engine_cases")
                .bind(format!("model:decision:{before}")).fetch_one(&pool).await.unwrap_or(false)
        }).await;
    }
    if scenario == FraudCase::Statement {
        assert!(send(json!({"run_id":"sandbox-run","n":3,"kind":"CALLER_UPDATE","at":CITY_NOW,
            "message_id":"sandbox-message","info":"HOW_IT_HAPPENED","evidence_id":"ST-sandbox",
            "text":"","attachments":[]})).await.unwrap().status().is_success());
    }
    if reviews {
        let action_id = || sqlx::query_scalar::<_,String>("SELECT city_action FROM engine_actions
            WHERE request->>'type'='REQUEST_FREEZE' AND state='pending' LIMIT 1").fetch_optional(&pool);
        let receipt = tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if let Some(id) = action_id().await.unwrap() {break id;}
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }).await;
        if let Ok(action_id) = receipt {
            active.store(true, Ordering::SeqCst);
            assert!(send(json!({"run_id":"sandbox-run","n":3,"kind":"ACTION_RESULT","at":CITY_NOW,"action_id":action_id,
                "result":{"status":"ACCEPTED","freeze_id":"sandbox-hold","kind":"TEMPORARY","expires_at":"2041-05-01T10:21:00Z"}})).await.unwrap().status().is_success());
            assert!(send(json!({"run_id":"sandbox-run","n":4,"kind":"CALLER_UPDATE","at":"2041-05-01T10:09:00Z",
                "message_id":"sandbox-message","info":"HOW_IT_HAPPENED","text":"","evidence_id":"ST-sandbox","attachments":[]})).await.unwrap().status().is_success());
        }
    }
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let (temporary, permanent): (bool, bool) = sqlx::query_as(include_str!("../hold_classification.sql"))
        .fetch_one(&pool).await.unwrap();
    let result = json!({"id":id,"theft":expected.is_some() || scenario == FraudCase::ExpiredWatch,
        "recoverable":expected.is_some(), "permanent":permanent,"temporary":temporary,
        "decision":decision,"sol":sol,"decision_reused":saved.is_some(),
        "sol_reused":prior_sol.is_some() && !sol.is_null()});
    std::fs::write(capture.with_extension("result"), result.to_string()).unwrap();
    drop(process);
    server.abort();
}

