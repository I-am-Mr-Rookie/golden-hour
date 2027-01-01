use crate::{
    city::{CityClient, CityRun, Error, RunStatus},
    engine::Engine,
};
use chrono::{DateTime, FixedOffset, TimeDelta};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    time::Duration,
};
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
    let mut active = HashSet::new();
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
                active.retain(|(_, id)| *id != task);
            }
            _ = tick.tick(), if active.len() < 2 => {
                if !matches!(crate::hydrate::ready(&city, &city.pool).await, Ok(true)) { continue; }
                let rows = sqlx::query_as::<_, (i64, String)>(
                    "SELECT r.id, r.external_run_id FROM city_runs r
                     WHERE city_url=$1 AND city_instance=$2 AND (ended_at IS NULL OR EXISTS(
                         SELECT 1 FROM city_events e WHERE e.run_id=r.id AND e.n<=r.replay_cursor AND processed_at IS NULL))
                     ORDER BY ended_at NULLS FIRST, id DESC LIMIT 8",
                ).bind(&city.source.city_url).bind(&city.source.city_instance).fetch_all(&city.pool).await;
                let Ok(rows) = rows else { eprintln!("Engine could not read run queue"); continue; };
                clocks.retain(|id, _| rows.iter().any(|(run, _)| id == run));
                for (id, external) in rows {
                    if active.len() == 2 { break; }
                    if active.iter().any(|(run, _)| *run == id) { continue; }
                    let run = city.bind_run(id, external);
                    let engine = engine.clone();
                    let mut sync = clocks.remove(&id).unwrap_or_default();
                    let task = jobs.spawn(async move {
                        if let Err(error) = poll(&run, &engine, &mut sync).await {
                            eprintln!("Engine run {}: {error}", run.id);
                        }
                        (id, sync)
                    });
                    active.insert((id, task.id()));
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
    if let Some(clock) = clock.filter(|clock| !clock.ended()) {
        engine.advance(run, &clock).await?;
    }
    lock.commit().await?;
    Ok(())
}

async fn load_clock(run: &CityRun, sync: &mut ClockSync) -> Result<ClockLoad, Error> {
    let row: Option<(String, String, f64, String, bool)> = sqlx::query_as(
        "SELECT start.payload->>'starts_at', start.payload->>'ends_at',
                (start.payload->>'seconds_per_minute')::float8, last.at,
                r.ended_at IS NOT NULL OR EXISTS(
                    SELECT 1 FROM city_events finish WHERE finish.run_id=r.id AND finish.kind='RUN_ENDED')
         FROM city_runs r
         JOIN city_events start ON start.run_id=r.id AND start.kind='RUN_STARTED' AND start.n<=r.replay_cursor
             AND jsonb_typeof(start.payload->'seconds_per_minute')='number'
             AND jsonb_typeof(start.payload->'starts_at')='string'
             AND jsonb_typeof(start.payload->'ends_at')='string'
         JOIN LATERAL (
             SELECT payload->>'at' AS at FROM city_events WHERE run_id=r.id AND n<=r.replay_cursor
                 AND jsonb_typeof(payload->'at')='string' ORDER BY n DESC LIMIT 1
         ) last ON true
         WHERE r.id=$1 ORDER BY start.n LIMIT 1",
    ).bind(run.id).fetch_optional(&run.city.pool).await?;
    let Some((start, end, speed, last, ended)) = row else {
        return Ok(ClockLoad::Prestart);
    };
    let (start, end, last) = (parse_time(&start)?, parse_time(&end)?, parse_time(&last)?);
    if !(speed > 0.0 && speed <= 600.0) || end < start {
        return Err(Error::InvalidResponse);
    }
    let now = Instant::now();
    if ended {
        return make_clock(last, end, speed, now, true).map(ClockLoad::Ready);
    }
    if !sync.sample.as_ref().is_some_and(|sample| sample.ended)
        && sync.refresh_at.is_none_or(|refresh| refresh <= now)
    {
        // A replayed start describes the schedule, not when this worker first saw City time.
        let response = run.run_state().await;
        sync.refresh_at = Some(Instant::now() + CITY_SYNC_INTERVAL);
        sync.sample = None;
        let state = response?;
        if state.run_id != run.external_id() {
            return Err(Error::InvalidResponse);
        }
        if state.status != RunStatus::Joining {
            sync.sample = Some(CitySample {
                at: parse_time(&state.at)?,
                end: state.ends_at.as_deref().map(parse_time).transpose()?,
                observed_by: now,
                ended: state.status == RunStatus::Ended,
            });
        }
    }
    let Some(sample) = &sync.sample else {
        return Ok(ClockLoad::WaitForCity);
    };
    let end = sample.end.map_or(end, |actual| actual.min(end));
    let now = Instant::now();
    let remaining_ms = (end - sample.at).num_milliseconds().max(0);
    let elapsed_ms = (now.duration_since(sample.observed_by).as_secs_f64() * 60_000.0 / speed)
        .min(remaining_ms as f64) as i64;
    let estimate = if sample.ended {
        sample.at
    } else {
        sample.at + TimeDelta::milliseconds(elapsed_ms)
    };
    make_clock(last.max(estimate), end, speed, now, sample.ended).map(ClockLoad::Ready)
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
