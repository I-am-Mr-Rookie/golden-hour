use crate::{
    city::{CityClient, CityRun, Error},
    engine::Engine,
};
use chrono::{DateTime, FixedOffset, TimeDelta};
use serde_json::Value;
use std::{collections::HashSet, time::Duration};
use tokio::{
    task::JoinSet,
    time::{MissedTickBehavior, interval},
};

pub(crate) struct Clock {
    pub at: DateTime<FixedOffset>,
    pub end: DateTime<FixedOffset>,
    pub ended: bool,
}

pub(crate) async fn worker(city: CityClient, engine: Engine) {
    let mut active = HashSet::new();
    let mut jobs = JoinSet::new();
    let mut tick = interval(Duration::from_millis(300));
    let mut ready = false;
    tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            Some(result) = jobs.join_next_with_id() => {
                let task = match result { Ok((id, _)) => id, Err(error) => error.id() };
                active.retain(|(_, id)| *id != task);
            }
            _ = tick.tick(), if active.len() < 2 => {
                if !ready {
                    ready = matches!(crate::hydrate::ready(&city, &city.pool).await, Ok(true));
                    if !ready { continue; }
                }
                let rows = sqlx::query_as::<_, (i64, String)>(
                    "SELECT r.id, r.external_run_id FROM city_runs r
                     WHERE city_url=$1 AND city_instance=$2 AND (ended_at IS NULL OR EXISTS(
                         SELECT 1 FROM city_events e WHERE e.run_id=r.id AND e.n<=r.replay_cursor AND processed_at IS NULL))
                     ORDER BY ended_at NULLS FIRST, id DESC LIMIT 8",
                ).bind(&city.source.city_url).bind(&city.source.city_instance).fetch_all(&city.pool).await;
                let Ok(rows) = rows else { eprintln!("Engine could not read run queue"); continue; };
                for (id, external) in rows {
                    if active.len() == 2 { break; }
                    if active.iter().any(|(run, _)| *run == id) { continue; }
                    let run = city.bind_run(id, external);
                    let engine = engine.clone();
                    let task = jobs.spawn(async move {
                        if let Err(error) = poll(&run, &engine).await {
                            eprintln!("Engine run {}: {error}", run.id);
                        }
                    });
                    active.insert((id, task.id()));
                }
            }
        }
    }
}

async fn poll(run: &CityRun, engine: &Engine) -> Result<(), Error> {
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
    let clock = clock(run).await?;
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
    if let Some(clock) = clock.filter(|clock| !clock.ended) {
        engine.advance(run, &clock).await?;
    }
    lock.commit().await?;
    Ok(())
}

async fn clock(run: &CityRun) -> Result<Option<Clock>, Error> {
    let row: Option<(String, String, i64, i64, String, bool)> = sqlx::query_as(
        "SELECT start.payload->>'starts_at', start.payload->>'ends_at',
                (start.payload->>'seconds_per_minute')::bigint,
                greatest(0, extract(epoch FROM (clock_timestamp()-start.received_at))::bigint),
                last.payload->>'at', r.ended_at IS NOT NULL
         FROM city_runs r
         JOIN city_events start ON start.run_id=r.id AND start.kind='RUN_STARTED' AND start.n<=r.replay_cursor
         JOIN city_events last ON last.run_id=r.id AND last.n=r.replay_cursor
         WHERE r.id=$1 ORDER BY start.n LIMIT 1",
    ).bind(run.id).fetch_optional(&run.city.pool).await?;
    row.map(|(start, end, speed, elapsed, last, ended)| {
        let start = parse_time(&start)?;
        let end = parse_time(&end)?;
        let last = parse_time(&last)?;
        let elapsed = TimeDelta::try_minutes(elapsed / speed).ok_or(Error::InvalidResponse)?;
        let estimate = start
            .checked_add_signed(elapsed)
            .ok_or(Error::InvalidResponse)?;
        Ok(Clock {
            at: last.max(estimate).min(end),
            end,
            ended,
        })
    })
    .transpose()
}

pub(crate) fn parse_time(at: &str) -> Result<DateTime<FixedOffset>, Error> {
    DateTime::parse_from_rfc3339(at).map_err(|_| Error::InvalidResponse)
}
