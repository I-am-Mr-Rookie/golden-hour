use crate::{
    city::{CityClient, CityRun, Error},
    intake::{IngestError, Ingested, ingest},
};
use std::time::Duration;
use tokio::{task::JoinSet, time::sleep};

pub async fn worker(city: CityClient) {
    loop {
        match active_runs(&city).await {
            Ok(runs) => {
                let mut work = JoinSet::new();
                for run in runs {
                    work.spawn(async move {
                        let (joins, replay) = tokio::join!(connect_pending(&run), catch_up(&run));
                        if let Err(error) = joins {
                            eprintln!("City run {} bank join worker: {error}", run.id);
                        }
                        if let Err(error) = replay {
                            eprintln!("City run {} inbox replay: {error}", run.id);
                        }
                    });
                }
                while let Some(result) = work.join_next().await {
                    if result.is_err() {
                        eprintln!("City run maintenance task failed");
                    }
                }
            }
            Err(error) => eprintln!("City replay scan: {error}"),
        }
        sleep(Duration::from_secs(2)).await;
    }
}

async fn active_runs(city: &CityClient) -> Result<Vec<CityRun>, Error> {
    let rows: Vec<(i64, String)> = sqlx::query_as(
        "SELECT id, external_run_id FROM city_runs
         WHERE city_url=$1 AND city_instance=$2 AND ended_at IS NULL",
    )
    .bind(&city.source.city_url)
    .bind(&city.source.city_instance)
    .fetch_all(&city.pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(id, external)| city.bind_run(id, external))
        .collect())
}

pub(crate) async fn connect_pending(run: &CityRun) -> Result<(), Error> {
    let pending: Vec<(i64, String, String)> = sqlx::query_as(
        "SELECT e.n, e.payload->>'bank', e.payload->>'token'
         FROM city_events e LEFT JOIN city_writes w ON w.run_id=e.run_id AND w.intent='bank-join:'||e.n::text
         WHERE e.run_id=$1 AND e.kind='BANK_JOINED'
           AND (w.state IS NULL OR (w.state<>'finished' AND w.retry_at<=clock_timestamp()))
           AND NOT EXISTS (SELECT 1 FROM city_events later WHERE later.run_id=e.run_id
             AND later.kind IN ('RUN_STARTED','RUN_ENDED'))
         ORDER BY e.n",
    ).bind(run.id).fetch_all(&run.city.pool).await?;
    let mut work = JoinSet::new();
    for (n, bank, token) in pending {
        let run = run.clone();
        work.spawn(async move {
            run.connect_bank(&format!("bank-join:{n}"), &bank, &token)
                .await
        });
    }
    while let Some(result) = work.join_next().await {
        match result {
            Ok(Ok(()) | Err(Error::InProgress)) => (),
            Ok(Err(error)) => eprintln!("City run {} bank join delivery: {error}", run.id),
            Err(_) => eprintln!("City run {} bank join delivery task failed", run.id),
        }
    }
    Ok(())
}

pub(crate) async fn catch_up(run: &CityRun) -> Result<(), Error> {
    let after: i64 = sqlx::query_scalar("SELECT replay_cursor FROM city_runs WHERE id=$1")
        .bind(run.id)
        .fetch_one(&run.city.pool)
        .await?;
    let mut invalid = false;
    for event in run.inbox(after).await? {
        if event.get("run_id").and_then(serde_json::Value::as_str) != Some(run.external.as_str())
            || event
                .get("n")
                .and_then(serde_json::Value::as_i64)
                .is_none_or(|n| n <= 0)
        {
            invalid = true;
            continue;
        }
        match ingest(&run.city.pool, &run.city.source, event).await {
            Ok(Ingested::Event { run_id, .. }) if run_id == run.id => (),
            Err(IngestError::Storage) => return Err(Error::Storage),
            _ => invalid = true,
        }
    }
    if invalid {
        Err(Error::InvalidResponse)
    } else {
        Ok(())
    }
}
