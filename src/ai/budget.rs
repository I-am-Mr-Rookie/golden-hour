use sqlx::PgPool;

use super::{AiError, BudgetScope, Usage};

const DAY_SECONDS: i64 = 86_400;
const PRE_MAX: i64 = 15_000_000;
const JUDGING_MAX: i64 = 25_000_000;
const RUN_MAX: i64 = 1_500_000;
const META_MAX: i64 = 40_000_000;
pub(super) const DECISION_MAX: i64 = 1_500_000;
const JUDGING_START: i64 = 1_798_797_600;

#[derive(Clone, Copy)]
pub(super) struct Caps {
    pub(super) pre: i64,
    pub(super) judge: i64,
    pub(super) judge_at: i64,
    pub(super) caller: i64,
    pub(super) run: i64,
    pub(super) meta: i64,
}

impl Caps {
    #[cfg(test)]
    pub(super) fn caller_limit(self) -> i64 {
        self.caller
    }

    pub(super) fn from_env() -> Result<Self, AiError> {
        let caps = Self {
            pre: setting("AI_DAILY_MICROUSD", PRE_MAX)?,
            judge: setting("AI_JUDGING_MICROUSD", JUDGING_MAX)?,
            judge_at: setting("AI_JUDGING_START_UNIX", JUDGING_START)?,
            caller: setting("AI_CALLER_DAILY_MICROUSD", 750_000)?,
            run: setting("AI_RUN_MICROUSD", RUN_MAX)?,
            meta: setting("META_TOTAL_MICROUSD", META_MAX)?,
        };
        if caps.pre > PRE_MAX
            || caps.judge > JUDGING_MAX
            || caps.run > RUN_MAX
            || caps.meta > META_MAX
        {
            return Err(AiError::new("Invalid AI spend limits"));
        }
        Ok(caps)
    }
}

pub(super) fn positive(value: &str) -> Result<i64, AiError> {
    value
        .parse::<i64>()
        .ok()
        .filter(|n| *n > 0)
        .ok_or_else(|| AiError::new("Invalid numeric AI setting"))
}

fn setting(name: &str, default: i64) -> Result<i64, AiError> {
    super::env_text(name)?.map_or(Ok(default), |value| positive(&value))
}

struct Bucket<'a> {
    kind: &'static str,
    window: i64,
    subject: &'a str,
    limit: i64,
}

#[derive(Clone, Copy)]
pub(super) enum Wallet {
    OpenAi,
    Meta,
    OpenRouter,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Denied {
    Provider,
    Caller,
}

fn buckets(caps: Caps, scope: BudgetScope<'_>, at: i64) -> [Bucket<'_>; 4] {
    let judging = at >= caps.judge_at;
    let phase = i64::from(judging);
    let day = at.div_euclid(DAY_SECONDS) * 2 + phase;
    let global = if judging { caps.judge } else { caps.pre };
    [
        Bucket {
            kind: "phase",
            window: phase,
            subject: "",
            limit: global,
        },
        Bucket {
            kind: "day",
            window: day,
            subject: "",
            limit: global,
        },
        Bucket {
            kind: "caller",
            window: day,
            subject: scope.caller,
            limit: caps.caller,
        },
        Bucket {
            kind: "run",
            window: 0,
            subject: scope.run,
            limit: caps.run,
        },
    ]
}

pub(super) struct Hold<'a> {
    buckets: [Option<Bucket<'a>>; 5],
    pub(super) micros: i64,
}

pub(super) async fn reserve<'a>(
    pool: &PgPool,
    caps: Caps,
    scope: BudgetScope<'a>,
    wallet: Wallet,
    micros: i64,
    headroom: i64,
) -> Result<Result<Hold<'a>, Denied>, AiError> {
    let now =
        sqlx::query_scalar::<_, i64>("SELECT floor(extract(epoch FROM clock_timestamp()))::bigint")
            .fetch_one(pool)
            .await
            .map_err(|_| AiError::new("AI budget unavailable"))?;
    reserve_at(pool, caps, scope, wallet, micros, headroom, now).await
}

async fn reserve_at<'a>(
    pool: &PgPool,
    caps: Caps,
    scope: BudgetScope<'a>,
    wallet: Wallet,
    micros: i64,
    headroom: i64,
    now: i64,
) -> Result<Result<Hold<'a>, Denied>, AiError> {
    let [phase, day, caller, run] = buckets(caps, scope, now);
    let buckets = match wallet {
        Wallet::OpenAi => [Some(phase), Some(day), Some(caller), Some(run), None],
        Wallet::OpenRouter => [
            Some(phase),
            Some(day),
            Some(caller),
            Some(run),
            Some(Bucket {
                kind: "decision_total",
                window: 0,
                subject: "",
                // Reserve the final microdollar as a terminal marker for an unexpected provider overage.
                limit: DECISION_MAX - 1,
            }),
        ],
        Wallet::Meta => [
            Some(Bucket {
                kind: "meta_total",
                window: 0,
                subject: "",
                limit: caps.meta,
            }),
            None,
            Some(caller),
            None,
            None,
        ],
    };
    let Some(required) = micros.checked_add(headroom) else {
        return Err(AiError::new("Invalid AI reservation cost"));
    };
    if micros <= 0 {
        return Err(AiError::new("Invalid AI reservation cost"));
    }
    let budget_error = |_| AiError::new("AI budget unavailable");
    let mut tx = pool.begin().await.map_err(budget_error)?;
    for bucket in buckets.iter().flatten() {
        let denial = if bucket.kind == "caller" {
            Denied::Caller
        } else {
            Denied::Provider
        };
        if bucket.limit < required {
            tx.rollback().await.map_err(budget_error)?;
            return Ok(Err(denial));
        }
        let row = sqlx::query(
            "INSERT INTO ai_spend (kind, bucket, subject, micros) VALUES ($1,$2,$3,$4)
             ON CONFLICT (kind, bucket, subject) DO UPDATE
             SET micros = ai_spend.micros + EXCLUDED.micros
             WHERE ai_spend.micros <= $5",
        )
        .bind(bucket.kind)
        .bind(bucket.window)
        .bind(bucket.subject)
        .bind(micros)
        .bind(bucket.limit - required)
        .execute(&mut *tx)
        .await
        .map_err(budget_error)?;
        if row.rows_affected() == 0 {
            tx.rollback().await.map_err(budget_error)?;
            return Ok(Err(denial));
        }
    }
    tx.commit().await.map_err(budget_error)?;
    Ok(Ok(Hold { buckets, micros }))
}

impl Hold<'_> {
    #[cfg(test)]
    pub(super) async fn settle(self, pool: &PgPool, actual: i64) -> Result<(), AiError> {
        self.finish(pool, actual, None).await
    }

    pub(super) async fn settle_call(
        self,
        pool: &PgPool,
        usage: &Usage,
        outcome: &'static str,
    ) -> Result<(), AiError> {
        self.finish(pool, usage.cost_microusd, Some((usage, outcome)))
            .await
    }

    async fn finish(
        self,
        pool: &PgPool,
        actual: i64,
        record: Option<(&Usage, &'static str)>,
    ) -> Result<(), AiError> {
        let delta = actual - self.micros;
        let settle_error = |_| AiError::new("AI usage could not be settled");
        let mut tx = pool.begin().await.map_err(settle_error)?;
        for bucket in self.buckets.into_iter().flatten().filter(|_| delta != 0) {
            let row = sqlx::query(
                "UPDATE ai_spend SET micros = CASE
                    WHEN kind = 'decision_total' AND ($4 > 0 OR micros = $5) THEN $5
                    ELSE micros + $4 END
                 WHERE kind = $1 AND bucket = $2 AND subject = $3",
            )
            .bind(bucket.kind)
            .bind(bucket.window)
            .bind(bucket.subject)
            .bind(delta)
            .bind(DECISION_MAX)
            .execute(&mut *tx)
            .await
            .map_err(settle_error)?;
            if row.rows_affected() != 1 {
                return Err(AiError::new("AI reservation missing"));
            }
        }
        if let Some((usage, outcome)) = record {
            sqlx::query("INSERT INTO ai_provider_calls (usage, outcome) VALUES ($1, $2)")
                .bind(sqlx::types::Json(usage))
                .bind(outcome)
                .execute(&mut *tx)
                .await
                .map_err(settle_error)?;
        }
        tx.commit().await.map_err(settle_error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CAPS: Caps = Caps {
        pre: 100,
        judge: 100,
        judge_at: DAY_SECONDS + 30,
        caller: 70,
        run: 100,
        meta: 100,
    };
    const SCOPE: BudgetScope<'_> = BudgetScope {
        caller: "opaque-a",
        run: "synthetic-a",
    };

    #[test]
    fn phase_switch_gives_judging_its_own_ledger() {
        let before = buckets(CAPS, SCOPE, DAY_SECONDS + 29);
        let after = buckets(CAPS, SCOPE, DAY_SECONDS + 30);
        assert_ne!(before[0].window, after[0].window);
        assert_ne!(before[2].window, after[2].window);
        assert_eq!(before[3].window, after[3].window);
    }

    #[tokio::test]
    #[ignore = "requires a disposable Postgres test database"]
    async fn postgres_caps_survive_restart_and_deny_concurrent_overspend() {
        let url = std::env::var("R4_TEST_DATABASE_URL").expect("disposable database required");
        let pool = PgPool::connect(&url).await.unwrap();
        sqlx::raw_sql(include_str!("../../migrations/0004_ai.sql"))
            .execute(&pool)
            .await
            .unwrap();
        let (left, right) = tokio::join!(
            reserve_at(&pool, CAPS, SCOPE, Wallet::OpenAi, 60, 0, DAY_SECONDS),
            reserve_at(&pool, CAPS, SCOPE, Wallet::OpenAi, 60, 0, DAY_SECONDS)
        );
        assert_ne!(left.unwrap().is_ok(), right.unwrap().is_ok());
        pool.close().await;

        let pool = PgPool::connect(&url).await.unwrap();
        assert!(
            reserve_at(&pool, CAPS, SCOPE, Wallet::OpenAi, 11, 0, DAY_SECONDS)
                .await
                .unwrap()
                .is_err()
        );
        let hold = reserve_at(&pool, CAPS, SCOPE, Wallet::OpenAi, 10, 0, DAY_SECONDS)
            .await
            .unwrap()
            .unwrap();
        hold.settle(&pool, 0).await.unwrap();
        let other = BudgetScope {
            caller: "opaque-b",
            run: SCOPE.run,
        };
        assert!(
            reserve_at(&pool, CAPS, other, Wallet::OpenAi, 41, 0, DAY_SECONDS)
                .await
                .unwrap()
                .is_err()
        );
        assert!(
            reserve_at(&pool, CAPS, SCOPE, Wallet::OpenAi, 40, 0, DAY_SECONDS + 30)
                .await
                .unwrap()
                .is_ok()
        );
        let next = BudgetScope {
            caller: SCOPE.caller,
            run: "synthetic-next",
        };
        assert!(
            reserve_at(&pool, CAPS, next, Wallet::OpenAi, 70, 0, 2 * DAY_SECONDS)
                .await
                .unwrap()
                .is_err()
        );
        assert!(
            reserve_at(&pool, CAPS, next, Wallet::OpenAi, 60, 0, 2 * DAY_SECONDS)
                .await
                .unwrap()
                .is_ok()
        );
    }

    #[sqlx::test(migrations = "./migrations")]
    #[ignore = "requires a disposable Postgres test database"]
    async fn provider_wallets_share_only_the_caller_and_keep_prior_spend(pool: PgPool) {
        let before = DAY_SECONDS;
        let after = DAY_SECONDS + 30;
        let caps = Caps {
            pre: 60,
            judge: 70,
            ..CAPS
        };
        reserve_at(&pool, caps, SCOPE, Wallet::OpenAi, 60, 0, before)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            reserve_at(&pool, caps, SCOPE, Wallet::OpenAi, 11, 0, before)
                .await
                .unwrap()
                .err(),
            Some(Denied::Provider),
        );
        let (left, right) = tokio::join!(
            reserve_at(&pool, caps, SCOPE, Wallet::Meta, 10, 0, before),
            reserve_at(&pool, caps, SCOPE, Wallet::Meta, 10, 0, before)
        );
        assert_ne!(left.unwrap().is_ok(), right.unwrap().is_ok());
        reserve_at(&pool, caps, SCOPE, Wallet::OpenAi, 40, 0, after)
            .await
            .unwrap()
            .unwrap();
        let next = BudgetScope {
            caller: "opaque-b",
            run: SCOPE.run,
        };
        let (left, right) = tokio::join!(
            reserve_at(&pool, caps, next, Wallet::Meta, 50, 0, after),
            reserve_at(
                &pool,
                caps,
                BudgetScope {
                    caller: "opaque-c",
                    ..next
                },
                Wallet::Meta,
                50,
                0,
                after
            )
        );
        assert_ne!(left.unwrap().is_ok(), right.unwrap().is_ok());
        assert_eq!(
            reserve_at(&pool, caps, next, Wallet::Meta, 41, 0, after)
                .await
                .unwrap()
                .err(),
            Some(Denied::Provider),
        );
        let totals: Vec<(String, i64)> = sqlx::query_as(
            "SELECT kind, micros FROM ai_spend WHERE kind IN ('meta_total','run') ORDER BY kind",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(totals, [("meta_total".into(), 60), ("run".into(), 100)]);
    }
}
