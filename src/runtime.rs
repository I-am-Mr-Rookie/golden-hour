use crate::{
    city::{CityClient, CityRun, Error, RunStatus},
    engine::Engine,
};
use chrono::{DateTime, FixedOffset, TimeDelta};
use serde_json::Value;
use std::{collections::HashMap, time::Duration};
use tokio::{
    task::JoinSet,
    time::{Instant, MissedTickBehavior, interval},
};

const CITY_SYNC_INTERVAL: Duration = Duration::from_secs(5);
const CLOSE_MARGIN: Duration = Duration::from_secs(36);

pub(crate) struct Clock {
    pub at: DateTime<FixedOffset>,
    pub end: DateTime<FixedOffset>,
    deadline: Instant,
    close_margin: Duration,
}

impl Clock {
    #[cfg(test)]
    pub(crate) fn fixture(
        at: DateTime<FixedOffset>,
        end: DateTime<FixedOffset>,
        closing: bool,
    ) -> Self {
        Self {
            at,
            end,
            deadline: Instant::now()
                + if closing {
                    Duration::from_secs(10)
                } else {
                    CLOSE_MARGIN * 2
                },
            close_margin: CLOSE_MARGIN,
        }
    }

    pub(crate) fn ended(&self) -> bool {
        Instant::now() >= self.deadline
    }

    pub(crate) fn closing(&self) -> bool {
        self.deadline.saturating_duration_since(Instant::now()) <= self.close_margin
    }

    pub(crate) async fn ended_before_write(&self, run: &CityRun) -> Result<bool, Error> {
        Ok(self.ended() || ended_event(run).await? || self.ended())
    }
}

#[derive(Default)]
struct ClockSync {
    sample: Option<CitySample>,
    refresh_at: Option<Instant>,
}

struct CitySample {
    at: DateTime<FixedOffset>,
    end: Option<DateTime<FixedOffset>>,
    observed_by: Instant,
    ended: bool,
}

enum ClockLoad {
    Prestart,
    WaitForCity,
    Ready(Clock),
}

pub(crate) async fn worker(city: CityClient, engine: Engine) {
    tokio::join!(
        poll_runs(city.clone(), engine.clone()),
        engine.read_rule_changes(city)
    );
}

async fn poll_runs(city: CityClient, engine: Engine) {
    let mut active = HashMap::new();
    let mut clocks = HashMap::<i64, ClockSync>::new();
    let mut jobs = JoinSet::new();
    let mut tick = interval(Duration::from_millis(300));
    tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            Some(result) = jobs.join_next_with_id() => {
                let task = match result {
                    Ok((task, (run, clock))) => {
                        clocks.insert(run, clock);
                        task
                    }
                    Err(error) => error.id(),
                };
                active.remove(&task);
            }
            _ = tick.tick(), if active.len() < 2 => {
                if !matches!(crate::hydrate::ready(&city, &city.pool).await, Ok(true)) { continue; }
                let rows = sqlx::query_as::<_, (i64, String)>(
                    "SELECT r.id, r.external_run_id FROM city_runs r
                     WHERE city_url=$1 AND city_instance=$2 AND (ended_at IS NULL OR EXISTS(
                         SELECT 1 FROM city_events e WHERE e.run_id=r.id AND e.n<=r.replay_cursor AND processed_at IS NULL)
                         OR EXISTS (SELECT 1 FROM engine_rule_reads j WHERE j.run_id=r.id
                                    AND j.status IN ('ready','failed') AND j.reported_at IS NULL))
                     ORDER BY ended_at NULLS FIRST, id DESC LIMIT 8",
                ).bind(&city.source.city_url).bind(&city.source.city_instance).fetch_all(&city.pool).await;
                let Ok(rows) = rows else { eprintln!("Engine could not read run queue"); continue; };
                clocks.retain(|id, _| rows.iter().any(|(run, _)| id == run));
                for (id, external) in rows {
                    if active.len() == 2 { break; }
                    if active.values().any(|&run| run == id) { continue; }
                    let run = city.bind_run(id, external);
                    let engine = engine.clone();
                    let mut sync = clocks.remove(&id).unwrap_or_default();
                    let task = jobs.spawn(async move {
                        if let Err(error) = poll(&run, &engine, &mut sync).await {
                            eprintln!("Engine run {}: {error}", run.id);
                        }
                        (id, sync)
                    });
                    active.insert(task.id(), id);
                }
            }
        }
    }
}

async fn poll(run: &CityRun, engine: &Engine, sync: &mut ClockSync) -> Result<(), Error> {
    // This transaction owns only the advisory lock, not the intake row. A process
    // crash rolls it back without holding up acknowledgments on the event route.
    let mut lock = run.city.pool.begin().await?;
    let locked: bool = sqlx::query_scalar("SELECT pg_try_advisory_xact_lock($1)")
        .bind(-run.id)
        .fetch_one(&mut *lock)
        .await?;
    if !locked {
        return Ok(());
    }
    let clock = match load_clock(run, sync).await? {
        ClockLoad::Ready(clock) => Some(clock),
        ClockLoad::Prestart => None,
        ClockLoad::WaitForCity => return Ok(()),
    };
    let events: Vec<(i64, String, Value)> = sqlx::query_as(
        "SELECT e.n, e.kind, e.payload FROM city_events e JOIN city_runs r ON r.id=e.run_id
         WHERE e.run_id=$1 AND e.n<=r.replay_cursor AND e.processed_at IS NULL ORDER BY e.n LIMIT 12",
    ).bind(run.id).fetch_all(&run.city.pool).await?;
    for (n, kind, payload) in events {
        match engine.event(run, n, &kind, &payload, clock.as_ref()).await {
            Ok(()) => (),
            Err(Error::InvalidResponse | Error::InvalidPath | Error::TooLarge) => {
                sqlx::query("INSERT INTO engine_failures(run_id,n,kind) VALUES($1,$2,$3) ON CONFLICT DO NOTHING")
                    .bind(run.id).bind(n).bind(&kind).execute(&run.city.pool).await?;
            }
            Err(error) => return Err(error),
        }
        sqlx::query(
            "UPDATE city_events SET processed_at=clock_timestamp() WHERE run_id=$1 AND n=$2",
        )
        .bind(run.id)
        .bind(n)
        .execute(&run.city.pool)
        .await?;
    }
    if let Some(clock) = clock {
        engine.report_rule_changes(run, &clock).await?;
        if !clock.ended() {
            engine.advance(run, &clock).await?;
        }
    }
    lock.commit().await?;
    Ok(())
}

async fn load_clock(run: &CityRun, sync: &mut ClockSync) -> Result<ClockLoad, Error> {
    type ReceiptClock = (
        Option<String>,
        Option<String>,
        Option<f64>,
        Option<String>,
        bool,
    );
    let row: Option<ReceiptClock> = sqlx::query_as(
        "SELECT start.payload->>'starts_at', start.payload->>'ends_at',
                (start.payload->>'seconds_per_minute')::float8, last.at,
                r.ended_at IS NOT NULL OR EXISTS(
                    SELECT 1 FROM city_events finish WHERE finish.run_id=r.id AND finish.kind='RUN_ENDED')
         FROM city_runs r
         LEFT JOIN LATERAL (
             SELECT e.payload FROM city_events e
             WHERE e.run_id=r.id AND e.kind='RUN_STARTED' AND e.n<=r.replay_cursor
                AND jsonb_typeof(e.payload->'seconds_per_minute')='number'
                AND jsonb_typeof(e.payload->'starts_at')='string'
                AND jsonb_typeof(e.payload->'ends_at')='string'
             ORDER BY e.n LIMIT 1
         ) start ON true
         LEFT JOIN LATERAL (
             SELECT payload->>'at' AS at FROM city_events WHERE run_id=r.id AND n<=r.replay_cursor
                 AND jsonb_typeof(payload->'at')='string' ORDER BY n DESC LIMIT 1
         ) last ON true
         WHERE r.id=$1 AND (start.payload IS NOT NULL OR EXISTS (
             SELECT 1 FROM city_event_quarantine q JOIN city_events e USING (run_id,n)
             WHERE q.run_id=r.id AND q.n<=r.replay_cursor AND e.kind='RUN_STARTED'))",
    ).bind(run.id).fetch_optional(&run.city.pool).await?;
    let Some((start, end, speed, last, ended)) = row else {
        return Ok(ClockLoad::Prestart);
    };
    let last = last.as_deref().map(parse_time).transpose()?;
    let schedule = match (start.as_deref(), end.as_deref(), speed) {
        (Some(start), Some(end), Some(speed)) => {
            let (start, end) = (parse_time(start)?, parse_time(end)?);
            if !(speed > 0.0 && speed <= 600.0) || end < start {
                return Err(Error::InvalidResponse);
            }
            Some((end, speed))
        }
        _ => None,
    };
    let before_sync = Instant::now();
    if let (true, Some((end, speed))) = (ended, schedule) {
        return make_clock(last.unwrap_or(end), end, speed, before_sync, true).map(ClockLoad::Ready);
    }
    if !sync.sample.as_ref().is_some_and(|sample| sample.ended)
        && sync.refresh_at.is_none_or(|refresh| refresh <= before_sync)
    {
        refresh_city_sample(run, sync, before_sync).await?;
    }
    let Some(sample) = &sync.sample else {
        return Ok(ClockLoad::WaitForCity);
    };
    let now = Instant::now();
    let Some((end, speed)) = schedule else {
        // A quarantined start has no trustworthy speed. Use City samples without extrapolating.
        let end = sample
            .end
            .or_else(|| (ended || sample.ended).then_some(sample.at))
            .ok_or(Error::InvalidResponse)?;
        return Ok(ClockLoad::Ready(Clock {
            at: sample.at.min(end),
            end,
            deadline: if ended || sample.ended || sample.at >= end {
                now
            } else {
                sample.observed_by + CITY_SYNC_INTERVAL
            },
            close_margin: Duration::ZERO,
        }));
    };
    let end = sample.end.map_or(end, |actual| actual.min(end));
    let remaining_ms = (end - sample.at).num_milliseconds().max(0);
    let elapsed_ms = (now.duration_since(sample.observed_by).as_secs_f64() * 60_000.0 / speed)
        .min(remaining_ms as f64) as i64;
    let estimate = if sample.ended {
        sample.at
    } else {
        sample.at + TimeDelta::milliseconds(elapsed_ms)
    };
    make_clock(
        last.map_or(estimate, |at| at.max(estimate)),
        end,
        speed,
        now,
        sample.ended,
    )
    .map(ClockLoad::Ready)
}

async fn refresh_city_sample(
    run: &CityRun,
    sync: &mut ClockSync,
    before_sync: Instant,
) -> Result<(), Error> {
    // City time comes from the live response, not the replayed schedule.
    let response = run.run_state().await;
    sync.refresh_at = Some(Instant::now() + CITY_SYNC_INTERVAL);
    // Do not act on a stale sample when a refresh fails or the run is still joining.
    sync.sample = None;
    let state = response?;
    if state.run_id != run.external_id() {
        return Err(Error::InvalidResponse);
    }
    if state.status != RunStatus::Joining {
        sync.sample = Some(CitySample {
            at: parse_time(&state.at)?,
            end: state.ends_at.as_deref().map(parse_time).transpose()?,
            observed_by: before_sync,
            ended: state.status == RunStatus::Ended,
        });
    }
    Ok(())
}

fn make_clock(
    at: DateTime<FixedOffset>,
    end: DateTime<FixedOffset>,
    speed: f64,
    now: Instant,
    ended: bool,
) -> Result<Clock, Error> {
    let at = at.min(end);
    let remaining = if ended {
        0.0
    } else {
        (end - at).num_milliseconds() as f64 * speed / 60_000.0
    };
    let deadline = now
        .checked_add(Duration::try_from_secs_f64(remaining).map_err(|_| Error::InvalidResponse)?)
        .ok_or(Error::InvalidResponse)?;
    // At 9 seconds per city minute this gives close calls 36 real seconds, not 2 city minutes.
    let close_margin = CLOSE_MARGIN.min(Duration::from_secs_f64(speed * 4.0));
    Ok(Clock {
        at,
        end,
        deadline,
        close_margin,
    })
}

async fn ended_event(run: &CityRun) -> Result<bool, Error> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM city_events WHERE run_id=$1 AND kind='RUN_ENDED')",
    )
    .bind(run.id)
    .fetch_one(&run.city.pool)
    .await?)
}

pub(crate) fn parse_time(at: &str) -> Result<DateTime<FixedOffset>, Error> {
    DateTime::parse_from_rfc3339(at).map_err(|_| Error::InvalidResponse)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::intake::{Ingested, Source, ingest};
    use serde_json::json;
    use sqlx::PgPool;

    #[ignore = "requires disposable PostgreSQL"]
    #[sqlx::test(migrations = "./migrations")]
    async fn quarantined_start_uses_authoritative_clock_but_keeps_money_held(pool: PgPool) {
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let city_url = format!("http://{}", socket.local_addr().unwrap());
        let at = "2040-05-01T11:00:00Z";
        let end = "2040-05-01T12:00:00Z";
        let app = axum::Router::new().route(
            "/v1/runs/fixture-shift",
            axum::routing::get(move || async move {
                axum::Json(json!({
                    "run_id":"fixture-shift","status":"RUNNING","at":at,"ends_at":end,
                    "messages":[],"cases":[]
                }))
            }),
        );
        let server = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
        let source = Source {
            city_url,
            city_instance: "fixture-instance".into(),
        };
        let Ingested::Event { run_id, .. } = ingest(
            &pool,
            &source,
            json!({
                "run_id":"fixture-shift","n":1,"kind":"RUN_STARTED","at":at,"starts_at":at,
                "ends_at":end,"seconds_per_minute":"fixture-unreadable"
            }),
        )
        .await
        .unwrap() else {
            panic!("expected a durable event")
        };
        let client = CityClient::new(pool.clone(), source, "synthetic-key").unwrap();
        let run = client.run(run_id).await.unwrap();
        let ClockLoad::Ready(clock) = load_clock(&run, &mut ClockSync::default()).await.unwrap()
        else {
            panic!("expected authoritative time despite the unreadable start")
        };
        assert_eq!(clock.at, parse_time(at).unwrap());
        assert_eq!(clock.end, parse_time(end).unwrap());
        assert!(!clock.ended() && !clock.closing());
        assert!(
            sqlx::query_scalar::<_, bool>("SELECT city_money_blocked($1,'BCB')")
                .bind(run_id)
                .fetch_one(&pool)
                .await
                .unwrap()
        );
        server.abort();
    }
}
