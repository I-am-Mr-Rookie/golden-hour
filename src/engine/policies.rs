use super::{AssessmentTier, Case, Engine, actions::queue, fraud, string};
use crate::{
    ai::Intent,
    city::{Account, AccountView, CityRun, Document, DocumentQuery, Error, RunStatus},
    rules::{self, Cache, EffectiveRules, Evidence, Rejection, RuleBook},
    runtime::{Clock, parse_time},
};
use chrono::{DateTime, FixedOffset, NaiveDate};
use serde_json::{Value, json};
use sqlx::PgPool;

#[derive(Clone)]
pub(crate) struct Policies(pub(super) Cache);

impl Policies {
    pub(crate) fn new(pool: PgPool) -> Self {
        Self(Cache::new(pool))
    }

    pub(super) async fn at(
        &self,
        run: &CityRun,
        bank: &str,
        at: DateTime<FixedOffset>,
    ) -> Result<EffectiveRules, Error> {
        let scope = run.id.to_string();
        let (mut book, unseen) = self.book(run, bank, i64::MAX).await?;
        if unseen {
            return Ok(EffectiveRules {
                blocked: true,
                ..Default::default()
            });
        }
        self.0
            .load_basis_feedback(run.id, &mut book)
            .await
            .map_err(rule_error)?;
        Ok(book.at(&scope, bank, at))
    }

    pub(super) async fn book(
        &self,
        run: &CityRun,
        bank: &str,
        before: i64,
    ) -> Result<(RuleBook, bool), Error> {
        let scope = run.id.to_string();
        let mut book = self.0.base_book().await.map_err(rule_error)?;
        // One snapshot prevents a cursor advance between checking for and loading a withdrawal.
        let changes: Vec<(Value, bool, bool)> = sqlx::query_as(
            "SELECT e.payload, COALESCE(j.status='ready', false), e.n>r.replay_cursor
             FROM city_events e JOIN city_runs r ON r.id=e.run_id
             LEFT JOIN engine_rule_reads j USING (run_id,n)
             WHERE e.run_id=$1 AND e.kind='RULE_CHANGE'
               AND e.payload->>'bank'=$2 AND e.n<$3 ORDER BY e.n",
        )
        .bind(run.id)
        .bind(bank)
        .bind(before)
        .fetch_all(&run.city.pool)
        .await?;
        let unseen = changes.iter().any(|(_, _, ahead)| *ahead);
        for (change, ready, ahead) in changes {
            if ahead {
                continue;
            }
            let document: rules::Document = serde_json::from_value(change["document"].clone())
                .map_err(|_| Error::InvalidResponse)?;
            let card = if ready {
                self.0
                    .load_run_card(&scope, &document)
                    .await
                    .map_err(rule_error)?
            } else {
                None
            };
            book.apply_change(
                &scope,
                parse_time(string(&change, "at")?)?,
                bank,
                string(&change, "withdrawn")?,
                &document,
                card,
            )
            .map_err(rule_error)?;
        }
        Ok((book, unseen))
    }

    pub(super) async fn question_documents(
        &self,
        run: &CityRun,
        bank: &str,
        at: DateTime<FixedOffset>,
    ) -> Result<Vec<Value>, Error> {
        let (bank_docs, city_docs) =
            tokio::join!(question_catalog(run, bank), question_catalog(run, "CITY"));
        let approved: Vec<Value> = sqlx::query_scalar(
            "SELECT jsonb_build_object('id',id,'issuer',issuer,'title',title,'body',body)
               FROM portal_documents WHERE issuer IN ($1,'CITY') AND body IS NOT NULL
             UNION
             SELECT e.payload->'document' FROM city_events e JOIN city_runs r ON r.id=e.run_id
              WHERE e.run_id=$2 AND e.n<=r.replay_cursor AND e.kind='RULE_CHANGE' AND e.payload->>'bank'=$1
              AND (e.payload->>'at')::timestamptz <= $3::timestamptz",
        ).bind(bank).bind(run.id).bind(at.to_rfc3339()).fetch_all(&run.city.pool).await?;
        let mut effective = Vec::new();
        for documents in [bank_docs, city_docs].into_iter().flatten() {
            effective.extend(effective_question_documents(&documents, &approved, at));
        }
        Ok(effective)
    }

    pub(super) async fn rejection(
        &self,
        run: &CityRun,
        bank: &str,
        basis: &str,
        action: i64,
        reason: &str,
    ) -> Result<(), Error> {
        if let Some(reason) = Rejection::from_api(reason) {
            self.0
                .record_rejection(
                    run.id,
                    bank,
                    basis,
                    &format!("engine-action:{action}"),
                    reason,
                )
                .await
                .map_err(rule_error)?;
        }
        Ok(())
    }
}

async fn question_catalog(run: &CityRun, issuer: &str) -> Result<Vec<Document>, Error> {
    let mut docs = Vec::new();
    let mut previous_total = None;
    loop {
        let offset = docs.len() as u64;
        let page = run
            .documents(&DocumentQuery {
                limit: Some(50),
                offset: Some(offset),
                issuer: Some(issuer),
                format: None,
            })
            .await?;
        let end = offset + page.documents.len() as u64;
        if page.offset != offset
            || page.total > 256
            || previous_total.is_some_and(|total| total != page.total)
            || page.documents.len() > 50
            || end > page.total
            || (end < page.total) != page.next.is_some()
            || (end < page.total && end == offset)
            || page.documents.iter().any(|doc| doc.issuer != issuer)
        {
            return Err(Error::InvalidResponse);
        }
        previous_total = Some(page.total);
        docs.extend(page.documents);
        if end == page.total {
            return Ok(docs);
        }
    }
}

fn effective_question_documents(
    docs: &[Document],
    approved: &[Value],
    at: DateTime<FixedOffset>,
) -> Vec<Value> {
    let day = at
        .with_timezone(&FixedOffset::east_opt(6 * 3600).expect("valid city offset"))
        .date_naive();
    let eligible = |doc: &Document| {
        NaiveDate::parse_from_str(&doc.effective, "%Y-%m-%d").is_ok_and(|start| start <= day)
            && doc
                .withdrawn_at
                .as_deref()
                .is_none_or(|withdrawn| parse_time(withdrawn).is_ok_and(|time| time > at))
    };
    let replaced: std::collections::HashSet<_> = docs
        .iter()
        .filter(|doc| eligible(doc))
        .filter_map(|doc| doc.replaces.as_deref())
        .collect();
    docs.iter()
        .filter(|doc| eligible(doc) && !replaced.contains(doc.id.as_str()))
        .filter_map(|doc| {
            let body = doc.body.as_deref()?;
            approved
                .iter()
                .find(|row| {
                    row["id"] == doc.id
                        && row["issuer"] == doc.issuer
                        && row["body"].as_str() == Some(body)
                })
                .cloned()
        })
        .collect()
}

#[test]
fn question_sources_keep_only_unchanged_effective_text() {
    let doc = |id: &str,
               issuer: &str,
               effective: &str,
               replaces: Option<&str>,
               withdrawn_at: Option<&str>| Document {
        id: id.into(),
        issuer: issuer.into(),
        title: "Synthetic public guide".into(),
        issued: "2040-05-01".into(),
        effective: effective.into(),
        replaces: replaces.map(str::to_owned),
        body: Some(format!("Public guide {id}")),
        attachment: None,
        withdrawn_at: withdrawn_at.map(str::to_owned),
    };
    let docs = [
        doc("service-old", "BCB", "2040-05-01", None, None),
        doc(
            "service-live",
            "BCB",
            "2040-05-02",
            Some("service-old"),
            None,
        ),
        doc(
            "service-future",
            "BCB",
            "2040-05-03",
            Some("service-live"),
            None,
        ),
        doc("city-guide", "CITY", "2040-05-01", None, None),
        doc(
            "withdrawn",
            "BCB",
            "2040-05-01",
            None,
            Some("2040-05-01T18:00:00Z"),
        ),
        doc("changed", "BCB", "2040-05-01", None, None),
    ];
    let mut approved: Vec<_> = docs
        .iter()
        .map(|doc| json!({"id":doc.id,"issuer":doc.issuer,"body":doc.body}))
        .collect();
    approved[5]["body"] = json!("Different source text");
    let at = parse_time("2040-05-01T18:00:00Z").unwrap();
    let selected = effective_question_documents(&docs, &approved, at);
    assert_eq!(selected, [approved[1].clone(), approved[3].clone()]);
}

fn rule_error(error: rules::RuleError) -> Error {
    match error {
        rules::RuleError::Database => Error::Storage,
        _ => Error::InvalidResponse,
    }
}

impl Engine {
    pub(super) async fn plan_freeze(
        &self,
        run: &CityRun,
        case: &mut Case,
        account: &Account,
        trace: (i64, &[String]),
        clock: &Clock,
        rules: &EffectiveRules,
    ) -> Result<(), Error> {
        let (retained, trace_ids) = trace;
        let bank = &account.bank;
        let Some(assessment) = case.assessment(bank, &account.account_id) else {
            return Ok(());
        };
        let assessment_key = assessment.key.clone();
        let at = clock.at.to_rfc3339();
        let own_holds: Vec<_> = case.record["freezes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|row| {
                row["bank"] == *bank
                    && row["account"] == account.account_id
                    && row["kind"] == "TEMPORARY"
            })
            .collect();
        let one_lapsed = match own_holds.as_slice() {
            [row] if row["status"] == "LAPSED" => row["id"].as_str().map(str::to_owned),
            _ => None,
        };
        let free = free_balance(account).saturating_sub(reserved(run, account, None).await?);
        let left = retained.saturating_sub(held(case, &account.account_id));
        let available = left.min(free);
        if rules.blocked || trace_ids.is_empty() || retained <= 0 {
            return Ok(());
        }
        let (pending, accepted): (bool, i64) = sqlx::query_as("SELECT COALESCE(bool_or(state IN ('queued','pending')),false),
            count(*) FILTER (WHERE summary->>'status'='ACCEPTED') FROM engine_actions WHERE case_id=$1
            AND request->>'type'='REQUEST_FREEZE' AND request->>'account_id'=$2")
            .bind(&case.id).bind(&account.account_id).fetch_one(&run.city.pool).await?;
        let confirm_amount =
            retained.min(available.saturating_add(held(case, &account.account_id)));
        if confirm_amount > 0
            && let Some(confirm) = &rules.confirm
        {
            let proof = proof_for(
                run,
                case,
                account,
                trace_ids,
                confirm_amount,
                &confirm.rule.requirements(confirm_amount),
                false,
            )
            .await?;
            ask_for_missing(
                run,
                case,
                account,
                confirm_amount,
                trace_ids,
                &proof.missing,
            )
            .await?;
        }
        if pending || available <= 0 {
            return Ok(());
        }
        let mut selected = None;
        let mut decision_hold = None;
        let mut checked_proof = None;
        for (rule, temporary) in [
            (rules.permanent.as_ref(), false),
            (rules.temporary.as_ref(), true),
        ] {
            let Some(rule) = rule else {
                continue;
            };
            if !fraud::can_freeze(
                assessment,
                temporary,
                rules.temporary.is_some(),
                true,
                self.decision_required,
            ) {
                if assessment.requires_decision(self.decision_required) && !temporary {
                    decision_hold = Some(
                        if !assessment.decision_involved || assessment.independent_signals == 0 {
                            "A permanent freeze needs a sure decision-model verdict and an independent bank signal."
                        } else {
                            "A permanent freeze needs a Sol review of the same evidence."
                        },
                    );
                }
                continue;
            }
            let renewal = temporary && !own_holds.is_empty();
            if renewal && (!rule.rule.renewable || one_lapsed.is_none()
                || sqlx::query_scalar::<_,bool>("SELECT EXISTS (SELECT 1 FROM engine_actions WHERE case_id=$1
                    AND bank=$2 AND request->>'account_id'=$3 AND request->>'renewal_of' IS NOT NULL)")
                    .bind(&case.id).bind(bank).bind(&account.account_id).fetch_one(&run.city.pool).await?)
            {
                continue;
            }
            let Some(amount) = rule.rule.next_amount(available, accepted > 0) else {
                continue;
            };
            let unsure = !temporary
                && (assessment.requires_decision(self.decision_required)
                    || rules.temporary.is_some()
                    || assessment.tier == AssessmentTier::Suspected)
                && !assessment.model_involved;
            if unsure && !can_undo(rules) {
                if assessment.requires_decision(self.decision_required) {
                    decision_hold = Some(
                        "Sol did not corroborate involvement and no enforceable release path is available.",
                    );
                }
                continue;
            }
            let required = rule.rule.requirements(amount);
            let proof = proof_for(run, case, account, trace_ids, amount, &required, false).await?;
            checked_proof = Some((
                rule.basis.as_str(),
                amount,
                proof_summary(&required, &proof),
            ));
            if !proof.missing.is_empty() {
                ask_for_missing(run, case, account, amount, trace_ids, &proof.missing).await?;
                continue;
            }
            if temporary
                && rules.permanent.as_ref().is_some_and(|permanent| {
                    permanent.basis == rule.basis
                        && permanent.rule.requirements(amount).iter().all(|required| {
                            self::proof_contains(
                                *required,
                                &proof.ids,
                                &account.account_id,
                                trace_ids,
                            )
                        })
                })
            {
                continue;
            }
            selected = Some((
                &rule.basis,
                amount,
                proof.ids,
                temporary,
                rule.rule.minutes,
                renewal,
                unsure,
            ));
            break;
        }
        if let Some((basis, amount, evidence, temporary, minutes, renewal, unsure)) = selected {
            let needs_decision = assessment.requires_decision(self.decision_required);
            let channel = rules.channel.as_ref().map(|r| r.rule.name.as_str());
            // The key is the bank-affecting intent, not the observation time.
            let observed = if temporary {
                shortest_observed_hold(run, bank, basis).await?
            } else {
                None
            };
            let body = json!({"type":"REQUEST_FREEZE","account_id":account.account_id,"amount":amount,
                "basis":basis,"evidence":evidence,"channel":channel,"temporary":temporary,
                "retained":retained,"checked_at":at,"assessment":assessment_key,"rule_minutes":minutes,"observed_seconds":observed,
                "renewal_of":if renewal { one_lapsed.as_deref() } else { None }});
            let purpose = if renewal {
                format!(
                    "renew:{}",
                    one_lapsed.as_deref().ok_or(Error::InvalidResponse)?
                )
            } else {
                format!(
                    "freeze:{}:{accepted}:{amount}:{basis}:{temporary}:{}:{}:{}",
                    account.account_id,
                    channel.unwrap_or_default(),
                    evidence.join(","),
                    assessment_key
                )
            };
            queue(run, case, bank, &purpose, body).await?;
            if unsure {
                case.record["unsure"] = json!(true);
            }
            let reason = if unsure && needs_decision {
                UNSURE_SOL_ESCALATION
            } else if unsure {
                UNSURE_ESCALATION
            } else {
                "Current trace, balance and required evidence support the requested amount."
            };
            let proof = checked_proof.as_ref().map_or("", |(_, _, text)| text);
            let details = format!(
                "{reason} Account {}. Requested {amount} BDT; {available} BDT traced and available to lock. {proof}",
                account.account_id
            );
            let key = format!("guard:{purpose}");
            case.step(
                &key,
                &at,
                bank,
                "GUARD",
                "The guard queued a freeze",
                "QUEUED",
                &details,
                None,
            );
            case.cite(&key, &[basis], &[], unsure.then_some(reason));
        } else {
            let model_limited = assessment.tier == super::AssessmentTier::Suspected
                && !assessment.model_involved
                && rules.temporary.is_none()
                && rules.permanent.is_some();
            let reason = if let Some(reason) = decision_hold {
                reason
            } else if model_limited {
                let model_key = format!("model:{assessment_key}");
                let judgment = case.record["steps"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find(|s| s["key"] == model_key);
                match judgment
                    .map(|s| &s["model_decision"]["validation"])
                    .and_then(Value::as_str)
                {
                    Some("WITHHELD_UNCERTAIN") => {
                        "The judge did not corroborate involvement; no temporary hold is authorized."
                    }
                    Some("WITHHELD_MISSING_BANK_CITATIONS" | "WITHHELD_INVALID_CITATIONS") => {
                        "The judge did not cite the current bank records; no permanent hold was requested."
                    }
                    Some(_) => {
                        "A usable judge assessment was unavailable; no temporary hold is authorized."
                    }
                    None if self.ai.is_some() => {
                        "Permanent-only rule: waiting for a judge to corroborate involvement."
                    }
                    None => {
                        "Permanent-only rule: no judge is configured to corroborate involvement."
                    }
                }
            } else {
                "No current rule with complete evidence supports the amount."
            };
            let mut documents = Vec::new();
            let detail = match checked_proof {
                Some((basis, amount, proof)) => {
                    documents.push(basis);
                    format!(
                        "{reason} Account {}. Considered {amount} BDT; {available} BDT traced and available to lock. {proof}",
                        account.account_id
                    )
                }
                None => {
                    documents.extend(
                        rules
                            .permanent
                            .iter()
                            .chain(&rules.temporary)
                            .map(|rule| rule.basis.as_str()),
                    );
                    format!(
                        "{reason} Account {}. No amount was requested; {available} BDT traced and available to lock. Present: verified trace and account check. Rule-specific proof was not evaluated.",
                        account.account_id
                    )
                }
            };
            let key = format!("guard-held:{assessment_key}:{reason}");
            case.step(
                &key,
                &at,
                bank,
                "GUARD",
                "No freeze request yet",
                "HELD",
                &detail,
                None,
            );
            case.cite(&key, &documents, &[], Some(reason));
        }
        Ok(())
    }

    pub(super) async fn confirm(
        &self,
        run: &CityRun,
        case: &mut Case,
        clock: &Clock,
    ) -> Result<(), Error> {
        self.confirm_matching(run, case, clock, None).await
    }

    pub(super) async fn confirm_matching(
        &self,
        run: &CityRun,
        case: &mut Case,
        clock: &Clock,
        review: Option<(&str, &[Value])>,
    ) -> Result<(), Error> {
        let Some(freezes) = case.record["freezes"].as_array() else {
            return Ok(());
        };
        let mut reviews = Vec::new();
        for row in freezes {
            if review.is_some_and(|(bank, ids)| {
                row["bank"] != bank || row["status"] != "UNDER_REVIEW" || !ids.contains(&row["id"])
            }) {
                continue;
            }
            if !(row["status"] == "UNDER_REVIEW"
                || (row["status"] == "ACTIVE" && row["kind"] == "TEMPORARY"))
            {
                continue;
            }
            let bank = string(row, "bank")?;
            let id = string(row, "id")?;
            let account_id = string(row, "account")?;
            let assessment = case.assessment(bank, account_id);
            if assessment.is_some_and(|a| a.tier == AssessmentTier::Honest) {
                continue;
            }
            let rules = self.policies.at(run, bank, clock.at).await?;
            let renewable = assessment.is_some_and(|a| {
                matches!(a.tier, AssessmentTier::Involved | AssessmentTier::Suspected)
            }) && !rules.blocked
                && rules.temporary.as_ref().is_some_and(|temp| {
                    temp.rule.renewable
                        && temp
                            .rule
                            .next_amount(row["amount"].as_i64().unwrap_or_default(), true)
                            .is_some()
                })
                && case.record["freezes"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|hold| {
                        hold["bank"] == bank
                            && hold["account"] == account_id
                            && hold["kind"] == "TEMPORARY"
                    })
                    .count()
                    == 1;
            if renewable {
                reviews.push(HoldReview::new(row, "WATCHING", "Replacement can be checked once after expiry; existing held funds cannot be locked twice.")?
                    .basis(&rules.temporary.as_ref().expect("renewable requires a rule").basis));
            }
            let Some(assessment) =
                assessment.filter(|a| fraud::can_confirm(a, true, self.decision_required))
            else {
                let mut review = HoldReview::new(
                    row,
                    "HELD",
                    if self.decision_required {
                        "Confirmation needs a sure decision-model verdict, an independent bank signal and a Sol review of the same evidence."
                    } else {
                        "Confirmation needs at least one independent signal with verified corroboration, or two signals with a safe undo path."
                    },
                )?;
                if let Some(rule) = rules.confirm.as_ref().filter(|_| !rules.blocked) {
                    review = review.basis(&rule.basis);
                }
                reviews.push(review);
                continue;
            };
            let Some(rule) = rules.confirm.as_ref().filter(|_| !rules.blocked) else {
                reviews.push(HoldReview::new(
                    row,
                    "HELD",
                    "No currently enforceable rule authorizes confirmation.",
                )?);
                continue;
            };
            let account = run.account(account_id).await?;
            let amount = row["amount"].as_i64().ok_or(Error::InvalidResponse)?;
            let trace = incoming(case, bank, &account.account_id);
            let unsure = !assessment.model_involved;
            if unsure && !can_undo(&rules) {
                reviews.push(HoldReview::new(row, "HELD", "The judge has not corroborated involvement and the bank provides no enforceable undo path.")?.basis(&rule.basis));
                continue;
            }
            let required = rule.rule.requirements(amount);
            let proof = proof_for(run, case, &account, &trace, amount, &required, false).await?;
            let review = |result, reason| -> Result<_, Error> {
                Ok(HoldReview::new(row, result, reason)?
                    .basis(&rule.basis)
                    .proof(&required, &proof))
            };
            if !proof.missing.is_empty() {
                if !case.closed {
                    ask_for_missing(
                        run,
                        case,
                        &account,
                        amount,
                        &incoming(case, bank, &account.account_id),
                        &proof.missing,
                    )
                    .await?;
                }
                reviews.push(review(
                    "HELD",
                    "Required bank proof has not arrived; confirmation was not requested.",
                )?);
                continue;
            }
            let real = run.freeze(id).await?;
            if real.freeze_id != id || !fraud::same_hold(row, &account, &real) {
                reviews.push(review(
                    "HELD",
                    "Current freeze details did not match the local hold.",
                )?);
                continue;
            }
            if real.kind == "TEMPORARY"
                && !self.confirmation_window(run, bank, row, clock.at).await?
            {
                reviews.push(review(
                    "HELD",
                    "The conservative eligibility window has ended.",
                )?);
                continue;
            }
            let purpose = format!(
                "confirm:{id}:{}:{}:{}",
                rule.basis,
                proof.ids.join(","),
                assessment.key
            );
            queue(run, case, bank, &purpose, json!({"type":"CONFIRM_FREEZE","freeze_id":id,
                "account_id":account.account_id,"basis":rule.basis,"evidence":proof.ids,"amount":amount,"assessment":assessment.key})).await?;
            let reason = if unsure && assessment.requires_decision(self.decision_required) {
                UNSURE_SOL_ESCALATION
            } else if unsure {
                UNSURE_ESCALATION
            } else if real.kind == "TEMPORARY"
                && fraud::credible_expiry(
                    row,
                    rules.temporary.as_ref().and_then(|temp| temp.rule.minutes),
                )
                .is_some_and(|expiry| expiry - clock.at < chrono::TimeDelta::minutes(10))
            {
                "Current proof arrived inside the ten-minute target; requested before conservative expiry."
            } else {
                "Validated involvement, an independent signal and required bank proof support confirmation."
            };
            reviews.push(review("QUEUED", reason)?);
        }
        if reviews.iter().any(|review| {
            review.result == "QUEUED"
                && matches!(review.reason, UNSURE_ESCALATION | UNSURE_SOL_ESCALATION)
        }) {
            case.record["unsure"] = json!(true);
        }
        for review in reviews {
            review.write(case, clock, false);
        }
        Ok(())
    }

    async fn confirmation_window(
        &self,
        run: &CityRun,
        bank: &str,
        freeze: &Value,
        dispatch: DateTime<FixedOffset>,
    ) -> Result<bool, Error> {
        let started = parse_time(string(freeze, "at")?)?;
        // A new policy cannot give an existing temporary freeze a longer life.
        let original =
            self.policies
                .book(run, bank, i64::MAX)
                .await?
                .0
                .at(&run.id.to_string(), bank, started);
        let original_minutes = original
            .temporary
            .filter(|rule| freeze["basis"] == rule.basis)
            .and_then(|rule| rule.rule.minutes);
        let expires = fraud::credible_expiry(freeze, original_minutes);
        Ok(expires.is_some_and(|expiry| (expiry - dispatch).num_seconds() > 180))
    }

    pub(super) async fn authorize_dispatch(
        &self,
        run: &CityRun,
        case: &Case,
        bank: &str,
        request: &Value,
        id: i64,
        clock: &Clock,
    ) -> Result<bool, Error> {
        let kind = string(request, "type")?;
        let account_id = string(request, "account_id")?;
        let assessment = request["assessment"].as_str().and_then(|key| {
            case.assessment(bank, account_id)
                .filter(|assessment| assessment.key == key)
        });
        if matches!(kind, "REQUEST_FREEZE" | "CONFIRM_FREEZE") && assessment.is_none() {
            return Ok(false);
        }
        let account = run.account(account_id).await?;
        if account.bank != bank
            || request["account_id"] != account.account_id
            || matches!(kind, "REQUEST_FREEZE" | "CONFIRM_FREEZE") && fraud::is_business(&account)
        {
            return Ok(false);
        }
        let history = if matches!(kind, "REQUEST_FREEZE" | "CONFIRM_FREEZE") {
            Some(
                run.account_transfers(&account.account_id, None, None)
                    .await?,
            )
        } else {
            None
        };
        let state = run.run_state().await?;
        if state.status != RunStatus::Running
            || state.run_id != run.external_id()
            || !crate::hydrate::ready(&run.city, &run.city.pool).await?
        {
            return Ok(false);
        }
        let at = parse_time(&state.at)?;
        let rules = self.policies.at(run, bank, at).await?;
        if rules.blocked {
            return Ok(false);
        }
        let basis = request["basis"].as_str();
        let amount = request["amount"].as_i64().unwrap_or_default();
        let evidence: Vec<_> = request["evidence"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        let mut trace = incoming(case, bank, &account.account_id);
        let required = match kind {
            "REQUEST_FREEZE" => {
                if at >= clock.end || amount <= 0 {
                    return Ok(false);
                }
                let temporary = request["temporary"].as_bool().unwrap_or(false);
                let Some(assessment) = assessment else {
                    return Ok(false);
                };
                let reversible = !temporary
                    && (assessment.requires_decision(self.decision_required)
                        || rules.temporary.is_some()
                        || assessment.tier == AssessmentTier::Suspected)
                    && !assessment.model_involved
                    && can_undo(&rules);
                if !fraud::can_freeze(
                    assessment,
                    temporary,
                    rules.temporary.is_some(),
                    reversible,
                    self.decision_required,
                ) {
                    return Ok(false);
                }
                if temporary
                    && rules.permanent.as_ref().is_some_and(|permanent| {
                        basis == Some(permanent.basis.as_str())
                            && permanent.rule.requirements(amount).iter().all(|required| {
                                proof_contains(*required, &evidence, &account.account_id, &trace)
                            })
                    })
                {
                    return Ok(false);
                }
                let Some(rule) = (if temporary {
                    rules.temporary
                } else {
                    rules.permanent
                }) else {
                    return Ok(false);
                };
                if basis != Some(rule.basis.as_str())
                    || request["channel"].as_str()
                        != rules.channel.as_ref().map(|r| r.rule.name.as_str())
                {
                    return Ok(false);
                }
                if let Some(previous) = request["renewal_of"].as_str()
                    && (!temporary
                        || !rule.rule.renewable
                        || !case.record["freezes"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .any(|row| {
                                row["id"] == previous
                                    && row["bank"] == bank
                                    && row["account"] == account_id
                                    && row["status"] == "LAPSED"
                            }))
                {
                    return Ok(false);
                }
                let history = history.ok_or(Error::InvalidResponse)?;
                if history.account_id != account.account_id
                    || fraud::earlier_deal(case, bank, account_id, &history)
                {
                    return Ok(false);
                }
                let checked_at = parse_time(string(request, "checked_at")?)?;
                let mut newer_out = 0_i64;
                for transfer in history.transfers {
                    if matches!(transfer.dir, crate::city::Direction::Out)
                        && parse_time(&transfer.at)? >= checked_at
                        && !case.record["money"].as_array().is_some_and(|money| {
                            money.iter().any(|edge| edge["ref"] == transfer.reference)
                        })
                    {
                        newer_out = newer_out.saturating_add(transfer.amount.max(0));
                    }
                }
                let uncommitted =
                    free_balance(&account).saturating_sub(reserved(run, &account, Some(id)).await?);
                let available = request["retained"]
                    .as_i64()
                    .unwrap_or_default()
                    .saturating_sub(newer_out)
                    .saturating_sub(held(case, &account.account_id))
                    .min(uncommitted);
                let prior =
                    held(case, &account.account_id) > 0 || request["renewal_of"].is_string();
                if rule
                    .rule
                    .next_amount(available, prior)
                    .is_none_or(|allowed| amount > allowed)
                {
                    return Ok(false);
                }
                rule.rule.requirements(amount)
            }
            "CONFIRM_FREEZE" => {
                let Some(assessment) = assessment else {
                    return Ok(false);
                };
                let reversible = !assessment.model_involved
                    && can_undo(&rules);
                if !fraud::can_confirm(assessment, reversible, self.decision_required) {
                    return Ok(false);
                }
                let Some(rule) = rules.confirm else {
                    return Ok(false);
                };
                let id = string(request, "freeze_id")?;
                let freeze = run.freeze(id).await?;
                let history = history.ok_or(Error::InvalidResponse)?;
                let local = case.record["freezes"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find(|row| {
                        row["id"] == id && row["bank"] == bank && row["account"] == account_id
                    });
                if history.account_id != account_id
                    || fraud::earlier_deal(case, bank, account_id, &history)
                    || local.is_none_or(|row| !fraud::same_hold(row, &account, &freeze))
                    || freeze.freeze_id != id
                    || basis != Some(rule.basis.as_str())
                    || freeze.amount != amount
                    || freeze.account_id != account.account_id
                    || !matches!(freeze.status.as_str(), "ACTIVE" | "UNDER_REVIEW")
                {
                    return Ok(false);
                }
                if freeze.kind == "TEMPORARY" {
                    let Some(row) = local else { return Ok(false) };
                    if !self
                        .confirmation_window(run, bank, row, at.max(clock.at))
                        .await?
                    {
                        return Ok(false);
                    }
                }
                rule.rule.requirements(amount)
            }
            "RELEASE_FREEZE" => {
                let Some(rule) = rules.release else {
                    return Ok(false);
                };
                if request.get("assessment").is_some() {
                    if basis != Some(rule.basis.as_str())
                        || !assessment.is_some_and(|a| a.tier == AssessmentTier::Honest)
                    {
                        return Ok(false);
                    }
                    let id = string(request, "freeze_id")?;
                    let freeze = run.freeze(id).await?;
                    if freeze.freeze_id != id
                        || freeze.account_id != account_id
                        || amount != freeze.amount
                        || !case.record["freezes"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .any(|row| fraud::same_hold(row, &account, &freeze))
                    {
                        return Ok(false);
                    }
                    let proof = proof_for(
                        run,
                        case,
                        &account,
                        &trace,
                        amount,
                        &rule.rule.evidence,
                        true,
                    )
                    .await?;
                    return Ok(proof.missing.is_empty()
                        && proof.ids.iter().all(|id| evidence.contains(&id.as_str())));
                }
                if basis != Some(rule.basis.as_str())
                    || !case.source_accounts.contains(&account.account_id)
                    || !case.record["steps"].as_array().is_some_and(|steps| {
                        steps
                            .iter()
                            .rev()
                            .find(|step| step["kind"] == "RELEASE")
                            .is_some_and(|step| step["result"] == "QUEUED")
                    })
                {
                    return Ok(false);
                }
                let id = string(request, "freeze_id")?;
                let freeze = run.freeze(id).await?;
                if freeze.freeze_id != id
                    || freeze.account_id != account.account_id
                    || freeze.amount != amount
                    || freeze.status != "ACTIVE"
                    || !matches!(&account.view,AccountView::Full {customer_id,freezes,..} if customer_id==&case.customer
                        && freezes.iter().any(|item|item.freeze_id==id && item.account_id==freeze.account_id && item.amount==freeze.amount
                            && item.status==freeze.status && item.basis==freeze.basis && item.kind==freeze.kind))
                {
                    return Ok(false);
                }
                let Some(original) = super::casework::release_source(run, id, &account).await?
                else {
                    return Ok(false);
                };
                if !super::casework::release_verified_error(&original, &account) {
                    return Ok(false);
                }
                trace = incoming(&original, bank, &account.account_id);
                rule.rule.evidence
            }
            _ => return Ok(false),
        };
        let proof = proof_for(
            run,
            case,
            &account,
            &trace,
            amount,
            &required,
            kind == "RELEASE_FREEZE",
        )
        .await?;
        if proof.missing.is_empty() && proof.ids.iter().all(|id| evidence.contains(&id.as_str())) {
            if let Some(assessment) =
                assessment.filter(|_| matches!(kind, "REQUEST_FREEZE" | "CONFIRM_FREEZE"))
            {
                let veto: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM engine_judgments
                    WHERE case_id=$1
                      AND (evidence_key=$2 OR ($3 AND evidence_key IN ('decision:'||$2, 'sol:'||$2)))
                      AND result->>'validation'='VALIDATED' AND result->>'verdict'='honest')")
                    .bind(&case.id).bind(&assessment.key).bind(self.decision_required)
                    .fetch_one(&run.city.pool).await?;
                if veto {
                    return Ok(false);
                }
            }
            Ok(true)
        } else {
            Ok(false)
        }
    }
}

const UNSURE_ESCALATION: &str = "Unsure: two independent signals and an enforceable release rule support this reversible request.";
const UNSURE_SOL_ESCALATION: &str = "Unsure: Sol did not corroborate involvement. The decision model and a bank signal support a request that the bank's release rule can undo.";

fn can_undo(rules: &EffectiveRules) -> bool {
    rules.release.is_some() && !rules.blocked
}

fn proof_contains<S: AsRef<str>>(
    required: Evidence,
    supplied: &[S],
    account: &str,
    trace: &[String],
) -> bool {
    supplied.iter().map(AsRef::as_ref).any(|id| match required {
        Evidence::Trace => trace.iter().any(|reference| reference == id),
        Evidence::AccountCheck => id == account,
        Evidence::Statement => id.starts_with("ST-"),
        Evidence::PoliceReport => id.starts_with("F-"),
        Evidence::Approval => id.starts_with("AP-"),
    })
}

pub(super) fn incoming(case: &Case, bank: &str, account: &str) -> Vec<String> {
    case.record["money"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|edge| {
            edge["to_bank"] == bank && edge["to"] == account && edge["uncertain"] != true
        })
        .filter_map(|edge| edge["ref"].as_str().map(str::to_owned))
        .collect()
}

async fn shortest_observed_hold(
    run: &CityRun,
    bank: &str,
    basis: &str,
) -> Result<Option<i64>, Error> {
    Ok(sqlx::query_scalar("SELECT min(seconds)::bigint FROM (
        SELECT extract(epoch FROM COALESCE(f->>'lapsed_at', lapse.at)::timestamptz - (f->>'at')::timestamptz) AS seconds
        FROM city_runs r JOIN engine_cases c ON c.run_id=r.id
        CROSS JOIN LATERAL jsonb_array_elements(c.state->'record'->'freezes') f
        LEFT JOIN LATERAL (
            SELECT e.payload->>'at' AS at FROM city_events e WHERE e.run_id=r.id AND e.kind='FREEZE_LAPSED'
              AND f->>'lapsed_at' IS NULL AND e.processed_at IS NOT NULL
              AND e.payload->>'freeze_id'=f->>'id' AND e.payload->>'account_id'=f->>'account'
              AND e.payload->'amount'=f->'amount' AND jsonb_typeof(e.payload->'at')='string'
            ORDER BY e.n LIMIT 1
        ) lapse ON true
        WHERE r.city_url=$1 AND r.city_instance=$2 AND f->>'bank'=$3 AND f->>'basis'=$4
            AND f->>'kind'='TEMPORARY' AND f->>'status'='LAPSED' AND f->'accepted_time_verified' IS DISTINCT FROM 'false'::jsonb
        ) x WHERE seconds >= 1")
        .bind(&run.city.source.city_url).bind(&run.city.source.city_instance).bind(bank).bind(basis)
        .fetch_one(&run.city.pool).await?)
}

fn held(case: &Case, account: &str) -> i64 {
    case.record["freezes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|freeze| {
            freeze["account"] == account
                && matches!(freeze["status"].as_str(), Some("ACTIVE" | "UNDER_REVIEW"))
        })
        .filter_map(|freeze| freeze["amount"].as_i64())
        .fold(0, i64::saturating_add)
}

fn free_balance(account: &Account) -> i64 {
    let AccountView::Full {
        balance, freezes, ..
    } = &account.view
    else {
        return 0;
    };
    freezes
        .iter()
        .filter(|freeze| {
            matches!(
                freeze.status.as_str(),
                "ACTIVE" | "STARTING" | "UNDER_REVIEW"
            )
        })
        .fold(*balance, |free, freeze| {
            free.saturating_sub(freeze.amount.max(0))
        })
        .max(0)
}

async fn reserved(run: &CityRun, account: &Account, ignore: Option<i64>) -> Result<i64, Error> {
    Ok(sqlx::query_scalar("SELECT COALESCE(SUM((a.request->>'amount')::bigint),0)::bigint FROM engine_actions a
        JOIN engine_cases c ON c.id=a.case_id WHERE c.run_id=$1 AND a.bank=$2 AND a.request->>'account_id'=$3
        AND a.request->>'type'='REQUEST_FREEZE' AND a.state IN ('queued','pending') AND ($4::bigint IS NULL OR a.id<>$4)")
        .bind(run.id).bind(&account.bank).bind(&account.account_id).bind(ignore).fetch_one(&run.city.pool).await?)
}

fn proof_summary(required: &[Evidence], proof: &Proof) -> String {
    let labels = |missing| {
        required
            .iter()
            .filter(|item| proof.missing.contains(item) == missing)
            .map(|item| match item {
                Evidence::Trace => "verified trace",
                Evidence::AccountCheck => "account check",
                Evidence::Statement => "caller statement",
                Evidence::Approval => "bank approval",
                Evidence::PoliceReport => "verified police report",
            })
            .collect::<Vec<_>>()
            .join(", ")
    };
    let present = labels(false);
    let missing = labels(true);
    format!(
        "Present: {}. Missing: {}.",
        if present.is_empty() {
            "none identified"
        } else {
            &present
        },
        if missing.is_empty() { "none" } else { &missing }
    )
}

pub(super) struct HoldReview {
    bank: String,
    account: String,
    id: String,
    amount: Option<i64>,
    basis: Option<String>,
    detail: Option<String>,
    result: &'static str,
    reason: &'static str,
}

impl HoldReview {
    pub(super) fn new(
        row: &Value,
        result: &'static str,
        reason: &'static str,
    ) -> Result<Self, Error> {
        Ok(Self {
            bank: string(row, "bank")?.to_owned(),
            account: string(row, "account")?.to_owned(),
            id: string(row, "id")?.to_owned(),
            amount: row["amount"].as_i64(),
            basis: None,
            detail: None,
            result,
            reason,
        })
    }

    pub(super) fn basis(mut self, basis: &str) -> Self {
        self.basis = Some(basis.to_owned());
        self
    }

    pub(super) fn proof(mut self, required: &[Evidence], proof: &Proof) -> Self {
        self.detail = Some(proof_summary(required, proof));
        self
    }

    pub(super) fn write(self, case: &mut Case, clock: &Clock, releasing: bool) {
        let (prefix, title) = if releasing {
            ("hold-release", "Hold reviewed for release")
        } else {
            ("hold-review", "Hold reviewed against bank records")
        };
        let key = format!("{prefix}:{}:{}", self.id, self.reason);
        let amount = self.amount.map_or_else(
            || "No verified hold amount was recorded.".to_owned(),
            |amount| {
                if self.result == "QUEUED" {
                    format!("Requested {amount} BDT of the recorded hold.")
                } else {
                    format!("No action requested on the recorded {amount} BDT hold.")
                }
            },
        );
        let detail = self
            .detail
            .as_deref()
            .unwrap_or("Rule-specific proof was not evaluated.");
        let reason = format!(
            "{} Account {}. {amount} {detail}",
            self.reason, self.account
        );
        case.step(
            &key,
            &clock.at.to_rfc3339(),
            &self.bank,
            "HOLD_REVIEW",
            title,
            self.result,
            &reason,
            None,
        );
        let documents: Vec<_> = self.basis.as_deref().into_iter().collect();
        let unsure = self.result == "HELD"
            || matches!(self.reason, UNSURE_ESCALATION | UNSURE_SOL_ESCALATION);
        case.cite(&key, &documents, &[], unsure.then_some(self.reason));
    }
}

pub(super) struct Proof {
    pub ids: Vec<String>,
    pub missing: Vec<Evidence>,
}

pub(super) async fn proof_for(
    run: &CityRun,
    case: &Case,
    account: &Account,
    trace_ids: &[String],
    amount: i64,
    required: &[Evidence],
    releasing: bool,
) -> Result<Proof, Error> {
    let mut result = Proof {
        ids: trace_ids.to_vec(),
        missing: Vec::new(),
    };
    for &item in required {
        let id = match item {
            Evidence::Trace if !trace_ids.is_empty() => continue,
            Evidence::Trace => None,
            Evidence::AccountCheck => Some(account.account_id.clone()),
            Evidence::Statement if releasing && case.intent != Intent::ReleaseRequest => None,
            Evidence::Statement if releasing => {
                let mut found = None;
                for entry in case.evidence.iter().filter(|item| {
                    item.info == "HOW_IT_HAPPENED"
                        && item.message == case.message
                        && item.id.starts_with("ST-")
                }) {
                    let non_blank: bool = sqlx::query_scalar(
                        "SELECT EXISTS (SELECT 1 FROM city_events WHERE run_id=$1
                         AND COALESCE(payload->'result'->>'evidence_id',payload->>'evidence_id')=$2
                         AND COALESCE(payload->'result'->>'text',payload->>'text','') ~ '[^[:space:]]')",
                    )
                    .bind(run.id)
                    .bind(&entry.id)
                    .fetch_one(&run.city.pool)
                    .await?;
                    if non_blank {
                        found = Some(entry.id.clone());
                        break;
                    }
                }
                found
            }
            Evidence::Statement => case.evidence.iter().find(|item| item.info == "HOW_IT_HAPPENED" && item.message == case.message && item.id.starts_with("ST-")).map(|item| item.id.clone()),
            Evidence::PoliceReport => case.evidence.iter().find(|item| item.info == "POLICE_REPORT" && item.message == case.message && item.checked_file==Some(true))
                .and_then(|item| item.files.first()).cloned(),
            Evidence::Approval => sqlx::query_scalar::<_, String>("SELECT summary->>'approval' FROM engine_actions WHERE case_id=$1
                AND bank=$2 AND request->>'type'='ESCALATE' AND request->>'account_id'=$3 AND request->>'amount'=$4
                AND summary->>'approval' LIKE 'AP-%' LIMIT 1")
                .bind(&case.id).bind(&account.bank).bind(&account.account_id).bind(amount.to_string()).fetch_optional(&run.city.pool).await?,
        };
        if let Some(id) = id {
            result.ids.push(id);
        } else {
            result.missing.push(item);
        }
    }
    result.ids.sort_unstable();
    result.ids.dedup();
    Ok(result)
}

async fn ask_for_missing(
    run: &CityRun,
    case: &Case,
    account: &Account,
    amount: i64,
    trace: &[String],
    missing: &[Evidence],
) -> Result<(), Error> {
    for item in missing {
        match item {
            Evidence::Statement => ask(run, case, "HOW_IT_HAPPENED").await?,
            Evidence::PoliceReport => ask(run, case, "POLICE_REPORT").await?,
            Evidence::Approval if !trace.is_empty() => {
                queue(run, case, &account.bank, &format!("approve:{}:{amount}",account.account_id),
                    json!({"type":"ESCALATE","account_id":account.account_id,"amount":amount,"evidence":trace})).await?;
            }
            _ => (),
        }
    }
    Ok(())
}

pub(super) async fn ask(run: &CityRun, case: &Case, info: &str) -> Result<(), Error> {
    queue(
        run,
        case,
        &case.bank,
        &format!("ask:{}:{info}", case.message),
        json!({"type":"ASK_CALLER","info":info,"message_id":case.message}),
    )
    .await
}
