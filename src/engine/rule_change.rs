use super::{Engine, cases, string};
use crate::{
    ai::{BudgetScope, ModelTier, Usage},
    city::{CityClient, CityRun, Error},
    rules::{self, Quoted, ReadError, RuleCard},
    runtime::{Clock, parse_time},
};
use serde_json::{Value, json};
use std::{borrow::Cow, collections::HashSet, future::Future, time::Duration};

impl Engine {
    pub(crate) async fn read_rule_changes(&self, city: CityClient) {
        let mut tick = tokio::time::interval(Duration::from_millis(300));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tick.tick().await;
            if self.read_next_rule(&city).await.is_err() {
                eprintln!("Rule-change worker could not update its queue");
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
        }
    }

    async fn read_next_rule(&self, city: &CityClient) -> Result<(), Error> {
        // Separate lock namespace from run action processing. This claims only one read job.
        let mut lock = city.pool.begin().await?;
        let locked: bool = sqlx::query_scalar("SELECT pg_try_advisory_xact_lock(520, 1)")
            .fetch_one(&mut *lock)
            .await?;
        if !locked {
            return Ok(());
        }
        let next: Option<(i64, i64, String, Value, String, bool)> = sqlx::query_as(
            "SELECT j.run_id,j.n,r.external_run_id,e.payload,j.status,r.ended_at IS NOT NULL
             FROM engine_rule_reads j JOIN city_events e USING (run_id,n) JOIN city_runs r ON r.id=j.run_id
             WHERE j.status IN ('pending','reading') AND e.processed_at IS NOT NULL
               AND r.city_url=$1 AND r.city_instance=$2
             ORDER BY e.received_at,j.run_id,j.n LIMIT 1",
        ).bind(&city.source.city_url).bind(&city.source.city_instance).fetch_optional(&mut *lock).await?;
        let Some((run_id, n, external, event, status, ended)) = next else {
            return Ok(());
        };
        // A crash after claiming might have billed a call. Do not repeat an unknown paid attempt.
        let (status, reason, attempts) = if status == "reading" {
            (
                "failed",
                Cow::Borrowed("Document check was interrupted; the replacement is still blocked."),
                vec![],
            )
        } else if ended {
            (
                "failed",
                Cow::Borrowed("Run ended before the replacement could be checked."),
                vec![],
            )
        } else {
            sqlx::query("UPDATE engine_rule_reads SET status='reading' WHERE run_id=$1 AND n=$2")
                .bind(run_id)
                .bind(n)
                .execute(&city.pool)
                .await?;
            let run = city.bind_run(run_id, external);
            match tokio::time::timeout(Duration::from_secs(110), self.read_rule(&run, n, &event))
                .await
            {
                Ok(result) => result?,
                Err(_) => (
                    "failed",
                    Cow::Borrowed("Document check exceeded its time limit."),
                    vec![],
                ),
            }
        };
        sqlx::query(
            "UPDATE engine_rule_reads SET status=$3,reason=$4,attempts=$5 WHERE run_id=$1 AND n=$2",
        )
        .bind(run_id)
        .bind(n)
        .bind(status)
        .bind(reason.as_ref())
        .bind(json!(attempts))
        .execute(&mut *lock)
        .await?;
        lock.commit().await?;
        if status == "failed" {
            eprintln!("Rule change run {run_id} event {n}: {reason}");
        }
        Ok(())
    }

    async fn read_rule(&self, run: &CityRun, n: i64, event: &Value) -> Result<Outcome, Error> {
        let scope = run.id.to_string();
        let parsed = || -> Result<_, Error> {
            let doc: rules::Document = serde_json::from_value(event["document"].clone())
                .map_err(|_| Error::InvalidResponse)?;
            doc.metadata().map_err(|_| Error::InvalidResponse)?;
            Ok((
                doc,
                string(event, "bank")?,
                string(event, "withdrawn")?,
                parse_time(string(event, "at")?)?,
            ))
        };
        let Ok((doc, bank, old, at)) = parsed() else {
            return failed("Replacement document metadata is invalid.", vec![]);
        };
        let mut book = match self.policies.book(run, bank, n).await {
            Ok((book, _)) => book,
            Err(Error::Storage) => return Err(Error::Storage),
            Err(_) => return failed("Earlier rule history could not be validated.", vec![]),
        };
        if book
            .apply_change(&scope, at, bank, old, &doc, None)
            .is_err()
        {
            return failed(
                "Replacement issuer, date or withdrawal does not match the rule history.",
                vec![],
            );
        }
        let pdf = if let Some(file) = &doc.attachment {
            match run.rule_attachment(&file.id, &file.url).await {
                Ok(pdf) if pdf.starts_with(b"%PDF-") => Some(pdf),
                Ok(_) => return failed("Rule attachment is not a supported PDF.", vec![]),
                Err(Error::InvalidPath) => {
                    return failed("Rule attachment path is not approved for this run.", vec![]);
                }
                Err(Error::TooLarge) => {
                    return failed("Rule attachment exceeds the size limit.", vec![]);
                }
                Err(_) => return failed("Bank rule attachment could not be downloaded.", vec![]),
            }
        } else {
            None
        };
        let Some(ai) = self.ai.as_deref() else {
            return failed("Rule document reader is not configured.", vec![]);
        };
        let budget = BudgetScope {
            caller: "system:live-rule",
            run: &scope,
        };
        let text = match rules::prepare_rule_text(ai, budget, &doc, pdf.as_deref()).await {
            Ok(text) => text,
            Err(error) => {
                let audit = vec![attempt("SOURCE", error.reason(), error.usage())];
                return failed(error.into_reason(), audit);
            }
        };
        let (doc_ref, pdf_ref, text_ref) = (&doc, pdf.as_deref(), &text);
        let (result, mut attempts) = agreed_read(text.as_str(), |tier, feedback| async move {
            rules::extract_prepared(
                ai,
                budget,
                tier,
                doc_ref,
                pdf_ref,
                text_ref,
                feedback.as_ref(),
            )
            .await
            .map(|(card, usage)| (card, Some(usage)))
        })
        .await;
        if let Some(usage) = text.usage() {
            attempts.insert(0, attempt("SOURCE", "Source text prepared.", Some(usage)));
        }
        let card = match result {
            Ok(card) => card,
            Err(reason) => return failed(reason, attempts),
        };
        if book
            .apply_change(&scope, at, bank, old, &doc, Some(card.clone()))
            .is_err()
        {
            return failed(
                "The checked card does not match the announced replacement.",
                attempts,
            );
        }
        match self
            .policies
            .0
            .store(Some(&scope), &doc, pdf.as_deref(), &card)
            .await
        {
            Ok(()) => (),
            Err(rules::RuleError::Database) => return Err(Error::Storage),
            Err(_) => {
                return failed(
                    "The checked card could not be bound to the source document.",
                    attempts,
                );
            }
        }
        // A row left by an older reader or another revision is not evidence this check passed.
        match self.policies.0.load_run_card(&scope, &doc).await {
            Ok(Some(saved)) if agreement(&saved, &card) => Ok((
                "ready",
                Cow::Borrowed("Two independent readings agreed; the replacement was verified."),
                attempts,
            )),
            Err(rules::RuleError::Database) => Err(Error::Storage),
            _ => failed(
                "The cached reading conflicts with the verified replacement.",
                attempts,
            ),
        }
    }

    pub(crate) async fn report_rule_changes(
        &self,
        run: &CityRun,
        clock: &Clock,
    ) -> Result<(), Error> {
        let rows: Vec<(i64, Value, String, String)> = sqlx::query_as(
            "SELECT j.n,e.payload,j.status,j.reason FROM engine_rule_reads j JOIN city_events e USING (run_id,n)
             WHERE j.run_id=$1 AND j.status IN ('ready','failed') AND j.reported_at IS NULL ORDER BY j.n LIMIT 12",
        ).bind(run.id).fetch_all(&run.city.pool).await?;
        for (n, event, status, reason) in rows {
            let bank = string(&event, "bank")?;
            let ready = status == "ready";
            let ids = event["freezes_under_review"]
                .as_array()
                .map_or(&[][..], Vec::as_slice);
            for mut case in cases(run, false).await? {
                if !case.record["banks"]
                    .as_array()
                    .is_some_and(|banks| banks.iter().any(|item| item == bank))
                {
                    continue;
                }
                case.step(
                    &format!("rule-read:{n}"),
                    &clock.at.to_rfc3339(),
                    bank,
                    "RULE_CHANGE",
                    "Bank rule document check",
                    if ready { "VERIFIED" } else { "FAILED" },
                    &reason,
                    None,
                );
                case.save(run, !clock.ended()).await?;
                if ready && !clock.ended() && !ids.is_empty() {
                    match self
                        .confirm_matching(run, &mut case, clock, Some((bank, ids)))
                        .await
                    {
                        Ok(()) => case.save(run, true).await?,
                        Err(Error::Storage) => return Err(Error::Storage),
                        Err(_) => {
                            case.step(&format!("rule-review:{n}"), &clock.at.to_rfc3339(), bank,
                                "RULE_CHANGE", "Freeze review deferred", "HELD",
                                "A bank lookup failed. The freeze will be checked again without sending an unverified request.", None);
                            case.save(run, true).await?;
                        }
                    }
                }
            }
            sqlx::query("UPDATE engine_rule_reads SET reported_at=clock_timestamp() WHERE run_id=$1 AND n=$2")
                .bind(run.id).bind(n).execute(&run.city.pool).await?;
        }
        Ok(())
    }
}

type Outcome = (&'static str, Cow<'static, str>, Vec<Value>);

fn failed(reason: impl Into<Cow<'static, str>>, attempts: Vec<Value>) -> Result<Outcome, Error> {
    Ok(("failed", reason.into(), attempts))
}

fn attempt(stage: &str, reason: &str, usage: Option<&Usage>) -> Value {
    json!({"stage":stage,"reason":reason,"usage":usage})
}

fn has_actionable_clause(card: &RuleCard) -> bool {
    let x = card.extraction();
    x.permanent.is_some()
        || x.temporary.is_some()
        || x.confirm.is_some()
        || x.release.is_some()
        || x.channel.is_some()
}

async fn agreed_read<F>(
    text: &str,
    mut read: impl FnMut(ModelTier, Option<ReadError>) -> F,
) -> (Result<RuleCard, Cow<'static, str>>, Vec<Value>)
where
    F: Future<Output = Result<(RuleCard, Option<Usage>), ReadError>>,
{
    let text = text.to_ascii_lowercase();
    // shortcut: keywords only trigger retries, extend the list if new terms are missed.
    let mentions_action = [
        "freeze",
        "freezing",
        "frozen",
        "confirm",
        "release",
        "channel",
        "ফ্রিজ",
        "স্থায়ী",
        "স্থায়ী",
        "তুলে নে",
        "পর্যালোচনা",
        "নিশ্চিত",
        "চ্যানেল",
    ]
    .iter()
    .any(|term| text.contains(term));
    let mut prior = Vec::new();
    let mut audit = Vec::new();
    let mut feedback = None;
    for (tier, stage) in [
        (ModelTier::Small, "FIRST"),
        (ModelTier::Small, "INDEPENDENT"),
        (ModelTier::Strong, "ARBITRATION"),
        (ModelTier::Strong, "VERIFICATION"),
    ] {
        let result = read(tier, feedback.take()).await.and_then(|(card, usage)| {
            if mentions_action && !has_actionable_clause(&card) {
                Err(ReadError::missing_action_clause(usage))
            } else {
                Ok((card, usage))
            }
        });
        match result {
            Ok((card, usage)) => {
                audit.push(attempt(
                    stage,
                    "Reading passed source checks.",
                    usage.as_ref(),
                ));
                if prior.iter().any(|earlier| agreement(earlier, &card)) {
                    let result = if has_actionable_clause(&card) {
                        Ok(card)
                    } else {
                        Err(Cow::Borrowed(
                            "The new document does not authorize any bank action.",
                        ))
                    };
                    return (result, audit);
                }
                if !prior.is_empty() {
                    let mismatch = ReadError::disagreement();
                    audit.push(attempt("CROSS_CHECK", mismatch.reason(), None));
                    feedback = Some(mismatch);
                }
                prior.push(card);
            }
            Err(error) => {
                audit.push(attempt(stage, error.reason(), error.usage()));
                feedback = Some(error);
            }
        }
    }
    (
        Err(if prior.len() >= 2 {
            Cow::Borrowed("Independent readings disagree on the bank rule.")
        } else {
            feedback.map_or(
                Cow::Borrowed("Fewer than two readings passed the source checks."),
                ReadError::into_reason,
            )
        }),
        audit,
    )
}

fn agreement(a: &RuleCard, b: &RuleCard) -> bool {
    let (a, b) = (a.extraction(), b.extraction());
    fn same<T>(
        a: &Option<Quoted<T>>,
        b: &Option<Quoted<T>>,
        eq: impl FnOnce(&T, &T) -> bool,
    ) -> bool {
        match (a, b) {
            (None, None) => true,
            (Some(a), Some(b)) => eq(&a.rule, &b.rule),
            _ => false,
        }
    }
    fn set<T: Eq + std::hash::Hash>(a: &[T], b: &[T]) -> bool {
        a.iter().collect::<HashSet<_>>() == b.iter().collect::<HashSet<_>>()
    }
    fn bands(a: &[rules::Threshold], b: &[rules::Threshold]) -> bool {
        let keys = |rows: &[rules::Threshold]| {
            rows.iter()
                .map(|b| (b.above, b.inclusive, b.evidence))
                .collect::<HashSet<_>>()
        };
        keys(a) == keys(b)
    }
    fn freeze(a: &rules::FreezeRule, b: &rules::FreezeRule) -> bool {
        a.request_limit == b.request_limit
            && a.split == b.split
            && a.minutes == b.minutes
            && a.renewable == b.renewable
            && set(&a.evidence, &b.evidence)
            && bands(&a.additional, &b.additional)
    }
    a.kind == b.kind
        && same(&a.permanent, &b.permanent, freeze)
        && same(&a.temporary, &b.temporary, freeze)
        && same(&a.confirm, &b.confirm, |a, b| {
            a.before_expiry == b.before_expiry
                && set(&a.evidence, &b.evidence)
                && bands(&a.additional, &b.additional)
        })
        && same(&a.release, &b.release, |a, b| {
            set(&a.evidence, &b.evidence) && set(&a.conditions, &b.conditions)
        })
        && same(&a.channel, &b.channel, PartialEq::eq)
        && same(&a.expires, &b.expires, PartialEq::eq)
        && same(&a.partial, &b.partial, |a, b| {
            a.target == b.target && set(&a.topics, &b.topics)
        })
        && same(&a.ranges, &b.ranges, |a, b| {
            a.len() == b.len() && a.iter().all(|row| b.contains(row))
        })
}

#[cfg(test)]
mod tests;
