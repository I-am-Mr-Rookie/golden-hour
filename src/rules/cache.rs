use super::{Document, DocumentMeta, Extraction, RuleBook, RuleCard, RuleError, is_bank, validate};
use serde::Deserialize;
use sqlx::{PgPool, types::Json};

const CACHE_VERSION: &[u8] = b"golden-hour-rule-card-v1\0";
const CACHE_SCHEMA: i16 = 1;

#[derive(Clone)]
pub struct Cache(PgPool);

#[derive(Deserialize)]
struct StoredCard {
    meta: DocumentMeta,
    extraction: Extraction,
}

impl StoredCard {
    fn into_card(self) -> RuleCard {
        RuleCard {
            meta: self.meta,
            extraction: self.extraction,
        }
    }
}

fn scope(scope: Option<&str>) -> Result<&str, RuleError> {
    match scope {
        None => Ok(""),
        Some(value)
            if value
                .parse::<i64>()
                .is_ok_and(|id| id > 0 && id.to_string() == value) =>
        {
            Ok(value)
        }
        _ => Err(RuleError::Scope),
    }
}

fn source_key(doc: &Document, pdf: Option<&[u8]>) -> Result<Vec<u8>, RuleError> {
    let mut input = CACHE_VERSION.to_vec();
    let meta = serde_json::to_vec(&doc.metadata()?).map_err(|_| RuleError::Document)?;
    input.extend(meta);
    input.push(if pdf.is_some() { 1 } else { 0 });
    input.extend(doc.bytes(pdf)?);
    Ok(input)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rejection {
    Basis,
    Evidence,
    PoliceReport,
    Limit,
    Channel,
    Duplicate,
}

impl Rejection {
    pub fn from_api(reason: &str) -> Option<Self> {
        Some(match reason {
            "BASIS_INVALID" => Self::Basis,
            "EVIDENCE_MISSING" => Self::Evidence,
            "POLICE_REPORT_REQUIRED" => Self::PoliceReport,
            "OVER_LIMIT" => Self::Limit,
            "WRONG_CHANNEL" => Self::Channel,
            "DUPLICATE_REQUEST" => Self::Duplicate,
            _ => return None,
        })
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Basis => "BASIS_INVALID",
            Self::Evidence => "EVIDENCE_MISSING",
            Self::PoliceReport => "POLICE_REPORT_REQUIRED",
            Self::Limit => "OVER_LIMIT",
            Self::Channel => "WRONG_CHANNEL",
            Self::Duplicate => "DUPLICATE_REQUEST",
        }
    }
}

impl Cache {
    pub fn new(pool: PgPool) -> Self {
        Self(pool)
    }

    /// Startup reads only approved base cards hydrated by the operator, never calls a paid API.
    pub async fn base_book(&self) -> Result<RuleBook, RuleError> {
        Self::read_base(&self.0).await
    }

    pub(crate) async fn read_base<'a>(
        db: impl sqlx::PgExecutor<'a>,
    ) -> Result<RuleBook, RuleError> {
        let rows: Vec<Json<StoredCard>> = sqlx::query_scalar(
            "SELECT card FROM (SELECT DISTINCT ON (issuer, document_id) card FROM rule_cards \
               WHERE scope='' AND cache_version=$1 ORDER BY issuer, document_id, cached_at DESC, source_hash) latest \
             ORDER BY card->'meta'->>'effective', card->'meta'->>'issued', card->'meta'->>'id'",
        ).bind(CACHE_SCHEMA).fetch_all(db).await.map_err(|_| RuleError::Database)?;
        let mut book = RuleBook::new();
        for Json(row) in rows {
            book.insert(None, row.into_card())?;
        }
        Ok(book)
    }

    pub async fn load(
        &self,
        run: Option<&str>,
        doc: &Document,
        pdf: Option<&[u8]>,
    ) -> Result<Option<RuleCard>, RuleError> {
        let row = sqlx::query_scalar::<_, Json<StoredCard>>(
            "SELECT card FROM rule_cards WHERE scope=$1 AND source_hash=sha256($2::bytea) AND cache_version=$3",
        ).bind(scope(run)?).bind(source_key(doc, pdf)?).bind(CACHE_SCHEMA)
            .fetch_optional(&self.0).await.map_err(|_| RuleError::Database)?;
        let Some(Json(saved)) = row else {
            return Ok(None);
        };
        if saved.meta != doc.metadata()? {
            return Err(RuleError::Database);
        }
        // The versioned hash selects the same PDF validated against independent text at write time.
        Ok(Some(saved.into_card()))
    }

    /// Reopen a run's approved card using the trusted journal envelope, without re-fetching its PDF.
    pub async fn load_run_card(
        &self,
        run: &str,
        doc: &Document,
    ) -> Result<Option<RuleCard>, RuleError> {
        if doc.body.is_some() {
            return self.load(Some(run), doc, None).await;
        }
        let meta = doc.metadata()?;
        let mut rows = sqlx::query_scalar::<_, Json<StoredCard>>(
            "SELECT card FROM rule_cards WHERE scope=$1 AND issuer=$2 AND document_id=$3
             AND cache_version=$4 LIMIT 2",
        )
        .bind(scope(Some(run))?)
        .bind(&meta.issuer)
        .bind(&meta.id)
        .bind(CACHE_SCHEMA)
        .fetch_all(&self.0)
        .await
        .map_err(|_| RuleError::Database)?;
        match rows.pop() {
            None => Ok(None),
            Some(Json(row)) if rows.is_empty() && row.meta == meta => Ok(Some(row.into_card())),
            Some(_) => Err(RuleError::Document),
        }
    }

    pub async fn store(
        &self,
        run: Option<&str>,
        doc: &Document,
        pdf: Option<&[u8]>,
        card: &RuleCard,
    ) -> Result<(), RuleError> {
        Self::write_card(&self.0, run, doc, pdf, card).await
    }

    pub(crate) async fn write_card<'a>(
        db: impl sqlx::PgExecutor<'a>,
        run: Option<&str>,
        doc: &Document,
        pdf: Option<&[u8]>,
        card: &RuleCard,
    ) -> Result<(), RuleError> {
        if doc.metadata()? != card.meta {
            return Err(RuleError::Document);
        }
        if let Some(body) = &doc.body {
            validate(doc, body, card.extraction.clone())?;
        }
        sqlx::query(
            "INSERT INTO rule_cards(scope,source_hash,issuer,document_id,card,cache_version) \
                     VALUES($1,sha256($2::bytea),$3,$4,$5,$6) ON CONFLICT DO NOTHING",
        )
        .bind(scope(run)?)
        .bind(source_key(doc, pdf)?)
        .bind(&card.meta.issuer)
        .bind(&card.meta.id)
        .bind(Json(card))
        .bind(CACHE_SCHEMA)
        .execute(db)
        .await
        .map_err(|_| RuleError::Database)?;
        Ok(())
    }

    /// `attempt_key` is our opaque persisted action-intent key, not the request payload.
    pub async fn record_rejection(
        &self,
        run_id: i64,
        bank: &str,
        basis: &str,
        attempt_key: &str,
        reason: Rejection,
    ) -> Result<(), RuleError> {
        if run_id <= 0 || !is_bank(bank) || !opaque(basis) || !opaque(attempt_key) {
            return Err(RuleError::Scope);
        }
        sqlx::query(
            "INSERT INTO rule_rejections(run_id,bank,basis,attempt_key,reason) \
                     VALUES($1,$2,$3,$4,$5) ON CONFLICT DO NOTHING",
        )
        .bind(run_id)
        .bind(bank)
        .bind(basis)
        .bind(attempt_key)
        .bind(reason.as_str())
        .execute(&self.0)
        .await
        .map_err(|_| RuleError::Database)?;
        Ok(())
    }

    pub async fn rejected_attempt(
        &self,
        run_id: i64,
        attempt_key: &str,
    ) -> Result<bool, RuleError> {
        if run_id <= 0 || !opaque(attempt_key) {
            return Err(RuleError::Scope);
        }
        sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM rule_rejections WHERE run_id=$1 AND attempt_key=$2)",
        )
        .bind(run_id)
        .bind(attempt_key)
        .fetch_one(&self.0)
        .await
        .map_err(|_| RuleError::Database)
    }

    pub async fn load_basis_feedback(
        &self,
        run_id: i64,
        book: &mut RuleBook,
    ) -> Result<(), RuleError> {
        if run_id <= 0 {
            return Err(RuleError::Scope);
        }
        let rows: Vec<(String, String)> = sqlx::query_as(
            "SELECT DISTINCT bank,basis FROM rule_rejections WHERE run_id=$1 AND reason='BASIS_INVALID'",
        ).bind(run_id).fetch_all(&self.0).await.map_err(|_| RuleError::Database)?;
        let run = run_id.to_string();
        for (bank, basis) in rows {
            book.reject_basis(&run, &bank, &basis);
        }
        Ok(())
    }
}

fn opaque(value: &str) -> bool {
    (1..=128).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_:.".contains(&b))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rules::{Attachment, Evidence};
    use chrono::DateTime;
    use serde_json::json;

    #[test]
    fn canonical_run_scope_and_rejection_categories() {
        assert_eq!(scope(None).unwrap(), "");
        assert_eq!(scope(Some("12")).unwrap(), "12");
        assert!(scope(Some("012")).is_err());
        assert!(scope(Some("outside-run")).is_err());
        assert_eq!(
            Rejection::from_api("WRONG_CHANNEL"),
            Some(Rejection::Channel)
        );
        assert_eq!(Rejection::from_api("INSUFFICIENT_BALANCE"), None);
    }

    #[tokio::test]
    #[ignore = "requires dedicated empty Postgres via R5_TEST_DATABASE_URL"]
    async fn postgres_round_trip_and_isolation() {
        let url = std::env::var("R5_TEST_DATABASE_URL").expect("isolated fixture database URL");
        let pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .connect(&url)
            .await
            .expect("connect to fixture database");
        // Temp tables shadow any persistent tables for this connection only.
        sqlx::raw_sql("CREATE TEMP TABLE city_runs(id bigint PRIMARY KEY); INSERT INTO city_runs VALUES(12),(13);")
            .execute(&pool).await.unwrap();
        let migration = include_str!("../../migrations/0005_rules.sql")
            .replace("CREATE TABLE", "CREATE TEMP TABLE");
        // The only input is the checked-in migration; use the real DDL without writing durable tables.
        sqlx::raw_sql(sqlx::AssertSqlSafe(migration.as_str()))
            .execute(&pool)
            .await
            .unwrap();
        let cache = Cache::new(pool);
        let doc = Document {
            id: "Z-M1".into(),
            issuer: "BCB".into(),
            title: "Synthetic memo".into(),
            issued: "2026-01-01".into(),
            effective: "2026-03-01".into(),
            replaces: None,
            body: Some("A freeze requires a trace.".into()),
            attachment: None,
        };
        let extraction: Extraction = serde_json::from_value(json!({"kind":"MANUAL","permanent":{
            "quote":"A freeze requires a trace.","rule":{"evidence":["TRACE"],"additional":[],
            "request_limit":null,"split":"NOT_STATED","minutes":null}}}))
        .unwrap();
        let card = validate(&doc, "", extraction.clone()).unwrap();
        cache.store(None, &doc, None, &card).await.unwrap();
        cache.store(None, &doc, None, &card).await.unwrap();
        let changed_text = Document {
            body: Some("A freeze always requires a trace.".into()),
            ..doc.clone()
        };
        assert!(
            cache
                .load(None, &changed_text, None)
                .await
                .unwrap()
                .is_none()
        );
        assert!(cache.load(Some("12"), &doc, None).await.unwrap().is_none());

        let pdf_doc = Document {
            id: "Z-P1".into(),
            body: None,
            attachment: Some(Attachment {
                id: "Z-P1".into(),
                name: "sample.pdf".into(),
                content_type: "application/pdf".into(),
                url: "/unused".into(),
            }),
            ..doc.clone()
        };
        let pdf_card = validate(&pdf_doc, doc.body.as_ref().unwrap(), extraction).unwrap();
        let fixture_pdf = b"%PDF-synthetic-bytes-only";
        cache
            .store(Some("12"), &pdf_doc, Some(fixture_pdf), &pdf_card)
            .await
            .unwrap();
        assert_eq!(
            cache
                .load(Some("12"), &pdf_doc, Some(fixture_pdf))
                .await
                .unwrap(),
            Some(pdf_card.clone())
        );
        assert_eq!(
            cache.load_run_card("12", &pdf_doc).await.unwrap(),
            Some(pdf_card.clone())
        );
        assert!(cache.load_run_card("13", &pdf_doc).await.unwrap().is_none());
        let mismatched = Document {
            title: "Changed synthetic title".into(),
            ..pdf_doc.clone()
        };
        assert!(cache.load_run_card("12", &mismatched).await.is_err());
        assert!(
            cache
                .load(Some("12"), &pdf_doc, Some(b"%PDF-synthetic-changed"))
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            cache
                .load(Some("13"), &pdf_doc, Some(fixture_pdf))
                .await
                .unwrap()
                .is_none()
        );
        cache
            .store(
                Some("12"),
                &pdf_doc,
                Some(b"%PDF-competing-source"),
                &pdf_card,
            )
            .await
            .unwrap();
        assert!(cache.load_run_card("12", &pdf_doc).await.is_err());

        cache
            .record_rejection(12, "BCB", "Z-M1", "intent-local", Rejection::Basis)
            .await
            .unwrap();
        assert!(cache.rejected_attempt(12, "intent-local").await.unwrap());
        assert!(!cache.rejected_attempt(13, "intent-local").await.unwrap());
        let mut restarted = cache.base_book().await.unwrap();
        cache.load_basis_feedback(12, &mut restarted).await.unwrap();
        let at = DateTime::parse_from_rfc3339("2026-04-01T00:00:00+06:00").unwrap();
        assert!(restarted.at("12", "BCB", at).blocked);
        let other = restarted.at("13", "BCB", at).permanent.unwrap();
        assert_eq!(other.basis, "Z-M1");
        assert_eq!(other.rule.requirements(1), vec![Evidence::Trace]);
    }
}
