//! One operator publishes one reviewed base catalog before City actions begin.
mod input;

use crate::{
    ai::{AiClient, BudgetScope},
    city::{CityClient, Document as CityDocument},
    intake::BANKS,
    portal,
    rules::{self, Cache, Document, Extraction, RuleBook, RuleCard},
};
use chrono::{DateTime, FixedOffset};
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Postgres, Transaction, types::Json};
use std::{
    collections::HashSet,
    env,
    path::{Path, PathBuf},
};

type HResult<T> = Result<T, &'static str>;
const DATABASE: &str = "hydration database unavailable";

#[derive(Clone, Copy, Eq, PartialEq)]
enum Mode {
    Snapshot,
    DryRun,
    Stage,
    Approve,
}

impl Mode {
    fn parse(value: &str) -> HResult<Self> {
        match value {
            "snapshot" => Ok(Self::Snapshot),
            "dry-run" => Ok(Self::DryRun),
            "stage" => Ok(Self::Stage),
            "approve" => Ok(Self::Approve),
            _ => Err("invalid HYDRATE_MODE"),
        }
    }
}

pub(crate) async fn ready(city: &CityClient, pool: &PgPool) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM hydration_activation
            WHERE singleton AND ready AND city_url=$1 AND city_instance=$2)",
    )
    .bind(&city.source.city_url)
    .bind(&city.source.city_instance)
    .fetch_one(pool)
    .await
}

fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn digest(value: &impl Serialize) -> HResult<String> {
    Ok(hash(
        &serde_json::to_vec(value).map_err(|_| "cannot encode review")?,
    ))
}

pub(crate) async fn run(city: &CityClient, pool: &PgPool) -> HResult<()> {
    let mode = match env::var("HYDRATE_MODE") {
        Ok(value) => Mode::parse(&value)?,
        Err(env::VarError::NotPresent) => Mode::DryRun,
        Err(_) => return Err("invalid HYDRATE_MODE"),
    };
    let root = PathBuf::from(env::var_os("HYDRATE_DIR").ok_or("set HYDRATE_DIR")?)
        .canonicalize()
        .map_err(|_| "invalid HYDRATE_DIR")?;
    if !root.is_dir() {
        return Err("invalid HYDRATE_DIR");
    }
    let allow_paid = env::var("HYDRATE_ALLOW_PAID").as_deref() == Ok("1");
    let approval = env::var("HYDRATE_APPROVE_SHA256").ok();
    let replacement = match env::var("HYDRATE_REPLACE_SHA256") {
        Ok(value) => Some(value),
        Err(env::VarError::NotPresent) => None,
        Err(_) => return Err("invalid HYDRATE_REPLACE_SHA256"),
    };
    process(
        city,
        pool,
        &root,
        mode,
        allow_paid,
        (approval.as_deref(), replacement.as_deref()),
    )
    .await
}

async fn process(
    city: &CityClient,
    pool: &PgPool,
    root: &Path,
    mode: Mode,
    allow_paid: bool,
    (approval, replacement): (Option<&str>, Option<&str>),
) -> HResult<()> {
    let mut lock = single_flight(pool).await?;
    if mode == Mode::Snapshot {
        let (count, catalog_hash) = input::snapshot(city, Some(root)).await?;
        let reused = reuse_after_snapshot(city, pool, &catalog_hash).await;
        println!(
            "hydrate catalog_sha256={catalog_hash} documents={count} reused={} cost_microusd=0",
            matches!(&reused, Ok(true)),
        );
        return reused.map(|_| ());
    }
    if let Some(expected) = replacement {
        require_active_digest(&mut lock, expected).await?;
    }
    let (catalog, pdf_hashes, catalog_hash) = input::catalog(root)?;
    if mode == Mode::DryRun && !root.join("review.json").exists() {
        println!(
            "hydrate catalog_sha256={catalog_hash} documents={} cost_microusd=0",
            catalog.len()
        );
        return Ok(());
    }
    let review: input::Review = input::json(root, "review.json")?;
    if review.approved_catalog != catalog_hash || review.rules.is_empty() || review.rules.len() > 64
    {
        return Err("catalog approval or rule shortlist invalid");
    }
    let at = DateTime::parse_from_rfc3339(&review.city_time).map_err(|_| "invalid City time")?;
    let sources = load_sources(root, &catalog, &pdf_hashes, &review.rules)?;
    let cache = Cache::new(pool.clone());
    let ResolvedDrafts {
        mut cards,
        paid,
        cost,
    } = resolve_drafts(
        pool,
        &cache,
        &sources,
        mode,
        allow_paid,
        replacement.is_some(),
    )
    .await?;
    if cards.len() != sources.len() {
        println!(
            "hydrate dry_run validated={} missing_drafts={} cost_microusd=0",
            cards.len(),
            sources.len() - cards.len()
        );
        return Ok(());
    }
    cards.sort_unstable_by(|(_, left), (_, right)| {
        let l = left.meta();
        let r = right.meta();
        (&l.effective, &l.issued, &l.id).cmp(&(&r.effective, &r.issued, &r.id))
    });
    let mut book = RuleBook::new();
    for (_, card) in &cards {
        book.insert(None, card.clone())
            .map_err(|_| "inconsistent replacement ancestry")?;
    }
    check_coverage(&book, at)?;
    let review_cards: Vec<_> = cards
        .iter()
        .map(|(source, card)| {
            serde_json::json!({
                "source_sha256": source.source_hash,
                "verified_pdf_text_sha256": source.pdf.as_ref().map(|_| &source.verified_hash),
                "card": card,
            })
        })
        .collect();
    let package = serde_json::json!({
        "format": 1,
        "catalog_sha256": catalog_hash,
        "city_time": review.city_time,
        "rules": review_cards,
    });
    let package_hash = digest(&package)?;
    match mode {
        Mode::DryRun => (),
        Mode::Stage => {
            let output = serde_json::to_vec_pretty(&package).map_err(|_| "cannot encode review")?;
            input::write(root, "staged.json", &output)?;
        }
        Mode::Approve => {
            let staged: Value = input::json(root, "staged.json")?;
            if staged != package || approval != Some(package_hash.as_str()) {
                return Err("approval digest does not match current staged package");
            }
            let docs: Vec<Value> = catalog
                .iter()
                .filter(|doc| replacement.is_none() || doc.withdrawn_at.is_none())
                .map(serde_json::to_value)
                .collect::<Result<_, _>>()
                .map_err(|_| "cannot encode portal catalog")?;
            if let Some(expected) = replacement {
                replace_active(
                    city,
                    &mut lock,
                    expected,
                    (&package_hash, &catalog_hash),
                    at,
                    &cards,
                    &docs,
                )
                .await?;
                lock.commit().await.map_err(|_| DATABASE)?;
            } else {
                activate(
                    city,
                    pool,
                    &cache,
                    (&package_hash, &catalog_hash),
                    at,
                    &cards,
                    &docs,
                )
                .await?;
            }
        }
        Mode::Snapshot => return Err("snapshot finished before staging"),
    }
    println!(
        "hydrate reviewed_package_sha256={package_hash} rule_cards={} approved={} paid_calls={paid} cost_microusd={cost}",
        cards.len(),
        mode == Mode::Approve,
    );
    Ok(())
}

fn load_sources(
    root: &Path,
    catalog: &[CityDocument],
    pdf_hashes: &[Option<String>],
    choices: &[input::Selection],
) -> HResult<Vec<Source>> {
    let mut sources = Vec::with_capacity(choices.len());
    let mut selected = HashSet::new();
    for choice in choices {
        let index = catalog
            .iter()
            .position(|doc| doc.id == choice.id)
            .ok_or("unknown rule source")?;
        let city_doc = &catalog[index];
        if !selected.insert(choice.id.as_str())
            || !BANKS.contains(&city_doc.issuer.as_str())
            || city_doc.withdrawn_at.is_some()
        {
            return Err("ineligible or duplicate rule source");
        }
        let doc: Document = serde_json::from_value(
            serde_json::to_value(city_doc).map_err(|_| "invalid rule source")?,
        )
        .map_err(|_| "invalid rule source")?;
        let meta = doc.metadata().map_err(|_| "invalid rule metadata")?;
        let (pdf, verified, raw_hash) = match (&doc.body, &choice.verified_pdf_text) {
            (Some(body), None) if body.len() <= input::TEXT_MAX => {
                (None, String::new(), hash(body.as_bytes()))
            }
            (None, Some(file)) => {
                let raw = input::pdf(root, index)?;
                let sum = hash(&raw);
                if pdf_hashes[index].as_deref() != Some(&sum) {
                    return Err("PDF changed during hydration");
                }
                let text = String::from_utf8(input::bytes(root, file, input::TEXT_MAX)?)
                    .map_err(|_| "verified PDF text must be UTF-8")?;
                if text.trim().is_empty() {
                    return Err("verified PDF text is empty");
                }
                (Some(raw), text, sum)
            }
            _ => return Err("missing or inconsistent verified text"),
        };
        let source_hash = digest(&(&meta, &raw_hash, pdf.is_some()))?;
        let verified_hash = hash(verified.as_bytes());
        let supplied = choice
            .extraction
            .as_ref()
            .map(|file| input::json(root, file))
            .transpose()?;
        sources.push(Source {
            doc,
            pdf,
            verified,
            source_hash,
            verified_hash,
            supplied,
        });
    }
    for source in &sources {
        if source
            .doc
            .replaces
            .as_deref()
            .is_some_and(|id| !selected.contains(id))
        {
            return Err("missing named replacement ancestor");
        }
    }
    if catalog.iter().any(|doc| {
        doc.withdrawn_at.is_none()
            && doc
                .replaces
                .as_deref()
                .is_some_and(|id| selected.contains(id))
            && !selected.contains(doc.id.as_str())
    }) {
        return Err("shortlist omits a declared successor");
    }
    if BANKS
        .iter()
        .any(|bank| !sources.iter().any(|s| s.doc.issuer == *bank))
    {
        return Err("shortlist must cover all banks");
    }
    Ok(sources)
}

struct ResolvedDrafts<'a> {
    cards: Vec<(&'a Source, RuleCard)>,
    paid: usize,
    cost: i64,
}

async fn resolve_drafts<'a>(
    pool: &PgPool,
    cache: &Cache,
    sources: &'a [Source],
    mode: Mode,
    allow_paid: bool,
    replacing: bool,
) -> HResult<ResolvedDrafts<'a>> {
    let allow_paid = mode == Mode::Stage && allow_paid;
    let mut staged = Vec::with_capacity(sources.len());
    for source in sources {
        staged.push(draft(pool, cache, source).await?);
    }
    if allow_paid && staged.iter().any(Option::is_none) {
        let started: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM hydration_activation)")
            .fetch_one(pool)
            .await
            .map_err(|_| DATABASE)?;
        if started && !replacing {
            return Err("activation already started; paid extraction disabled");
        }
    }
    let mut cards = Vec::with_capacity(sources.len());
    let mut next_ai = None;
    let mut cost = 0_i64;
    let mut paid = 0;
    for (source, draft) in sources.iter().zip(staged) {
        let (card, charged) = match draft {
            Some(card) => (card, None),
            None if allow_paid => {
                if next_ai.is_none() {
                    next_ai = Some(
                        AiClient::from_env(pool.clone())
                            .map_err(|_| "paid stage not configured")?,
                    );
                }
                paid_draft(
                    pool,
                    source,
                    next_ai.as_ref().ok_or("paid stage not configured")?,
                )
                .await?
            }
            None if mode == Mode::DryRun => continue,
            None => {
                return Err(
                    "missing draft; supply reviewed extraction or explicitly enable paid stage",
                );
            }
        };
        if let Some(charged) = charged {
            cost = cost.saturating_add(charged);
            paid += 1;
            println!("hydrate draft_saved paid_calls={paid} cost_microusd={cost}");
        }
        cards.push((source, card));
    }
    Ok(ResolvedDrafts { cards, paid, cost })
}

struct Source {
    doc: Document,
    pdf: Option<Vec<u8>>,
    verified: String,
    source_hash: String,
    verified_hash: String,
    supplied: Option<Extraction>,
}

impl Source {
    fn validate(&self, extraction: Extraction) -> HResult<RuleCard> {
        rules::validate(&self.doc, &self.verified, extraction)
            .map_err(|_| "rule quote or provision failed verification")
    }
}

async fn draft(pool: &PgPool, cache: &Cache, source: &Source) -> HResult<Option<RuleCard>> {
    let cached = cache
        .load(None, &source.doc, source.pdf.as_deref())
        .await
        .map_err(|_| "rule cache unavailable")?;
    if let Some(supplied) = &source.supplied {
        let card = source.validate(supplied.clone())?;
        if cached.as_ref().is_some_and(|old| old != &card) {
            return Err("reviewed extraction conflicts with base cache");
        }
        return Ok(Some(card));
    }
    if let Some(card) = cached {
        return source.validate(card.extraction().clone()).map(Some);
    }
    let saved = sqlx::query_scalar::<_, Option<Json<Extraction>>>(
        "SELECT extraction FROM hydration_attempts WHERE source_hash=$1",
    )
    .bind(&source.source_hash)
    .fetch_optional(pool)
    .await
    .map_err(|_| DATABASE)?;
    match saved {
        Some(Some(Json(extraction))) => source.validate(extraction).map(Some),
        Some(None) => {
            Err("draft attempt unresolved; supply offline reviewed extraction, no automatic retry")
        }
        None => Ok(None),
    }
}

async fn paid_draft(
    pool: &PgPool,
    source: &Source,
    ai: &AiClient,
) -> HResult<(RuleCard, Option<i64>)> {
    // Do not reserve an attempt for bytes the model client cannot accept.
    if source
        .pdf
        .as_ref()
        .is_some_and(|bytes| bytes.len() > 4 * 1024 * 1024)
    {
        return Err("PDF exceeds paid reader limit; use offline reviewed extraction");
    }
    let claimed = sqlx::query(
        "INSERT INTO hydration_attempts(source_hash) VALUES ($1) ON CONFLICT DO NOTHING",
    )
    .bind(&source.source_hash)
    .execute(pool)
    .await
    .map_err(|_| DATABASE)?;
    if claimed.rows_affected() != 1 {
        return Err("draft attempt already reserved");
    }
    let scope = BudgetScope {
        caller: "system-hydration",
        run: "system-hydration",
    };
    let (card, usage) = rules::extract(
        ai,
        scope,
        &source.doc,
        source.pdf.as_deref(),
        source.pdf.as_ref().map(|_| source.verified.as_str()),
    )
    .await
    .map_err(|error| {
        let usage = error.usage();
        eprintln!(
            "hydrate stage_failed reason={} accounted_microusd={} usage_reported={} estimated={}",
            error.reason(),
            usage.map_or(0, |usage| usage.cost_microusd),
            usage.is_some(),
            usage.is_some_and(|usage| usage.estimated),
        );
        "paid draft failed; supply a reviewed offline extraction, no automatic retry"
    })?;
    sqlx::query(
        "UPDATE hydration_attempts SET extraction=$2, cost_microusd=$3 WHERE source_hash=$1",
    )
    .bind(&source.source_hash)
    .bind(Json(card.extraction()))
    .bind(usage.cost_microusd)
    .execute(pool)
    .await
    .map_err(|_| "paid draft could not be saved; supply a reviewed offline extraction, no automatic retry")?;
    Ok((card, Some(usage.cost_microusd)))
}

fn check_coverage(book: &RuleBook, at: DateTime<FixedOffset>) -> HResult<()> {
    for bank in BANKS {
        let rules = book.at("hydration-review", bank, at);
        if rules.blocked || (rules.permanent.is_none() && rules.temporary.is_none()) {
            return Err("no unambiguous active freeze basis for every bank");
        }
    }
    Ok(())
}

async fn reuse_after_snapshot(
    city: &CityClient,
    pool: &PgPool,
    catalog_digest: &str,
) -> HResult<bool> {
    let changed = sqlx::query(
        "UPDATE hydration_activation SET city_url=$1,city_instance=$2
         WHERE singleton AND ready AND catalog_digest=$3",
    )
    .bind(&city.source.city_url)
    .bind(&city.source.city_instance)
    .bind(catalog_digest)
    .execute(pool)
    .await
    .map_err(|_| DATABASE)?;
    if changed.rows_affected() == 1 {
        return Ok(true);
    }
    let active: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM hydration_activation WHERE singleton AND ready)",
    )
    .fetch_one(pool)
    .await
    .map_err(|_| DATABASE)?;
    if active {
        return Err("snapshot differs from the approved catalog; no endpoint switch");
    }
    Ok(false)
}

async fn single_flight(pool: &PgPool) -> HResult<Transaction<'static, Postgres>> {
    // A transaction-scoped lock releases after cancellation. Work commits independently.
    let mut lock = pool.begin().await.map_err(|_| DATABASE)?;
    let acquired: bool = sqlx::query_scalar("SELECT pg_try_advisory_xact_lock(1870314018)")
        .fetch_one(&mut *lock)
        .await
        .map_err(|_| DATABASE)?;
    if acquired {
        Ok(lock)
    } else {
        Err("hydration already running")
    }
}

/// Startup only: avoid City calls until the operator has approved the first catalog.
pub(crate) async fn reuse_configured_catalog(city: &CityClient, pool: &PgPool) -> HResult<bool> {
    if ready(city, pool).await.map_err(|_| DATABASE)? {
        return Ok(true);
    }
    let _lock = single_flight(pool).await?;
    let approved: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM hydration_activation
            WHERE singleton AND ready AND catalog_digest IS NOT NULL)",
    )
    .fetch_one(pool)
    .await
    .map_err(|_| DATABASE)?;
    if !approved {
        return Ok(false);
    }
    let (_, fingerprint) = input::snapshot(city, None).await?;
    reuse_after_snapshot(city, pool, &fingerprint).await
}

async fn require_active_digest(db: &mut sqlx::PgConnection, expected: &str) -> HResult<()> {
    let matches: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM hydration_activation WHERE singleton AND ready AND digest=$1)",
    )
    .bind(expected)
    .fetch_one(db)
    .await
    .map_err(|_| DATABASE)?;
    if !matches {
        return Err("replacement digest does not match the active catalog");
    }
    Ok(())
}

async fn replace_active(
    city: &CityClient,
    db: &mut sqlx::PgConnection,
    expected: &str,
    (digest, catalog_digest): (&str, &str),
    at: DateTime<FixedOffset>,
    cards: &[(&Source, RuleCard)],
    docs: &[Value],
) -> HResult<()> {
    require_active_digest(db, expected).await?;
    // Fail promptly instead of waiting behind intake. Reads keep seeing the old committed base.
    sqlx::query("LOCK TABLE city_runs, city_events IN SHARE ROW EXCLUSIVE MODE NOWAIT")
        .execute(&mut *db)
        .await
        .map_err(|_| "run journal is busy; stop new runs and retry")?;
    let busy: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM city_runs r WHERE ended_at IS NULL OR EXISTS(
             SELECT 1 FROM city_events e WHERE e.run_id=r.id AND e.processed_at IS NULL)
         OR EXISTS(SELECT 1 FROM engine_rule_reads j WHERE j.run_id=r.id AND j.reported_at IS NULL))",
    )
    .fetch_one(&mut *db)
    .await
    .map_err(|_| DATABASE)?;
    if busy {
        return Err("catalog replacement requires all runs to be ended and drained");
    }
    sqlx::query("DELETE FROM rule_cards WHERE scope=''")
        .execute(&mut *db)
        .await
        .map_err(|_| DATABASE)?;
    for (source, card) in cards {
        Cache::write_card(&mut *db, None, &source.doc, source.pdf.as_deref(), card)
            .await
            .map_err(|_| "cannot write replacement rule card")?;
    }
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM rule_cards WHERE scope=''")
        .fetch_one(&mut *db)
        .await
        .map_err(|_| DATABASE)?;
    if count != cards.len() as i64 {
        return Err("unexpected replacement base rule rows");
    }
    check_coverage(
        &Cache::read_base(&mut *db)
            .await
            .map_err(|_| "cannot load replacement base policy")?,
        at,
    )?;
    sqlx::query("DELETE FROM portal_documents")
        .execute(&mut *db)
        .await
        .map_err(|_| DATABASE)?;
    portal::store_documents(&mut *db, docs)
        .await
        .map_err(|_| "cannot publish replacement portal catalog")?;
    let updated = sqlx::query(
        "UPDATE hydration_activation SET city_url=$1,city_instance=$2,digest=$3,catalog_digest=$4,ready=true
         WHERE singleton AND ready AND digest=$5",
    )
    .bind(&city.source.city_url)
    .bind(&city.source.city_instance)
    .bind(digest)
    .bind(catalog_digest)
    .bind(expected)
    .execute(&mut *db)
    .await
    .map_err(|_| DATABASE)?;
    if updated.rows_affected() != 1 {
        return Err("active catalog changed during replacement");
    }
    Ok(())
}

async fn activate(
    city: &CityClient,
    pool: &PgPool,
    cache: &Cache,
    (digest, catalog_digest): (&str, &str),
    at: DateTime<FixedOffset>,
    cards: &[(&Source, RuleCard)],
    docs: &[Value],
) -> HResult<()> {
    let current: Option<(String, String, String, bool)> = sqlx::query_as(
        "SELECT city_url,city_instance,digest,ready FROM hydration_activation WHERE singleton",
    )
    .fetch_optional(pool)
    .await
    .map_err(|_| DATABASE)?;
    if let Some((url, instance, previous, ready)) = current {
        if previous != digest {
            return Err("another package owns base activation; use a fresh approved database");
        }
        if url != city.source.city_url || instance != city.source.city_instance {
            return Err("endpoint switch requires a matching API snapshot");
        }
        if ready {
            return Ok(());
        }
    } else {
        sqlx::query("INSERT INTO hydration_activation(singleton,city_url,city_instance,digest,catalog_digest) VALUES(true,$1,$2,$3,$4)")
            .bind(&city.source.city_url)
            .bind(&city.source.city_instance)
            .bind(digest)
            .bind(catalog_digest)
            .execute(pool)
            .await
            .map_err(|_| DATABASE)?;
    }
    for (source, card) in cards {
        cache
            .store(None, &source.doc, source.pdf.as_deref(), card)
            .await
            .map_err(|_| "cannot write approved rule card")?;
        let confirmed = cache
            .load(None, &source.doc, source.pdf.as_deref())
            .await
            .map_err(|_| "cannot reload approved rule card")?;
        if confirmed.as_ref() != Some(card) {
            return Err("stored card does not match approved card");
        }
    }
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM rule_cards WHERE scope=''")
        .fetch_one(pool)
        .await
        .map_err(|_| DATABASE)?;
    if count != cards.len() as i64 {
        return Err("unexpected base rule rows");
    }
    check_coverage(
        &cache
            .base_book()
            .await
            .map_err(|_| "cannot load base policy")?,
        at,
    )?;
    portal::store_documents(pool, docs)
        .await
        .map_err(|_| "cannot publish portal catalog")?;
    sqlx::query("UPDATE hydration_activation SET ready=true WHERE singleton AND digest=$1")
        .bind(digest)
        .execute(pool)
        .await
        .map_err(|_| DATABASE)?;
    Ok(())
}

#[cfg(test)]
#[path = "hydrate/tests.rs"]
mod tests;
