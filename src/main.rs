pub mod ai;
mod assistance;
pub mod city;
mod engine;
mod hydrate;
mod intake;
mod portal;
mod replay;
pub mod rules;
mod runtime;
pub mod trace;

use std::{env, sync::Arc, time::Duration};

use intake::{Source, State};
use sqlx::{
    ConnectOptions,
    postgres::{PgConnectOptions, PgPoolOptions},
};

#[tokio::main]
async fn main() {
    if let Err(message) = serve().await {
        eprintln!("Golden Hour: {message}");
        std::process::exit(1);
    }
}

async fn serve() -> Result<(), &'static str> {
    let key = env::var("CITY_KEY").map_err(|_| "CITY_KEY is required")?;
    if key.is_empty() || !key.bytes().all(|byte| byte.is_ascii_graphic()) {
        return Err("CITY_KEY must be a nonempty bearer token without whitespace");
    }
    let city_url = env::var("CITY_URL").map_err(|_| "CITY_URL is required")?;
    let city_instance = env::var("CITY_INSTANCE").map_err(|_| "CITY_INSTANCE is required")?;
    if city_instance.trim().is_empty() {
        return Err("CITY_INSTANCE must not be blank");
    }
    let port = env::var("PORT")
        .unwrap_or_else(|_| "8080".to_owned())
        .parse::<u16>()
        .map_err(|_| "PORT must be a valid port")?;
    let database_url = env::var("DATABASE_URL").map_err(|_| "DATABASE_URL is required")?;
    let database_options = database_url
        .parse::<PgConnectOptions>()
        .map_err(|_| "DATABASE_URL must be a PostgreSQL connection URL")?
        .disable_statement_logging();
    let pool = PgPoolOptions::new()
        .max_connections(10)
        .acquire_timeout(Duration::from_secs(2))
        .connect_with(database_options)
        .await
        .map_err(|_| "could not connect to PostgreSQL")?;
    let source = Source {
        city_url,
        city_instance,
    };
    let city = city::CityClient::new(pool.clone(), source.clone(), &key)
        .map_err(|_| "could not configure the City client; CITY_URL must be an HTTP origin")?;
    sqlx::migrate!()
        .run(&pool)
        .await
        .map_err(|_| "could not apply database migrations")?;
    if env::args().nth(1).as_deref() == Some("hydrate") {
        return hydrate::run(&city, &pool).await;
    }
    run_server(
        city,
        State {
            pool,
            source,
            key: Arc::from(key.into_bytes()),
        },
        port,
    )
    .await
}

async fn run_server(city: city::CityClient, state: State, port: u16) -> Result<(), &'static str> {
    let pool = state.pool.clone();
    portal::bootstrap(&pool).await?;
    let (ai, ai_status) = match ai::AiClient::from_env(pool.clone()) {
        Ok(ai) => {
            let status = ai.status();
            (Some(ai), status)
        }
        Err(error) => {
            eprintln!("Golden Hour: AI unavailable: {}", error.reason);
            (
                None,
                serde_json::json!({"enabled":false,"reason":error.reason}),
            )
        }
    };
    let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::UNSPECIFIED, port))
        .await
        .map_err(|_| "could not bind PORT")?;
    let readiness_city = city.clone();
    let startup_city = city.clone();
    tokio::spawn(async move {
        let pool = &startup_city.pool;
        let mut retry_reuse = true;
        let mut delays = [2, 5].into_iter();
        while !matches!(hydrate::ready(&startup_city, pool).await, Ok(true)) {
            if retry_reuse {
                match hydrate::reuse_configured_catalog(&startup_city, pool).await {
                    Ok(true) => continue,
                    Ok(false) => retry_reuse = false,
                    Err(reason) => {
                        eprintln!("Golden Hour: catalog reuse unavailable: {reason}");
                        retry_reuse = reason
                            != "snapshot differs from the approved catalog; no endpoint switch";
                    }
                }
            }
            tokio::time::sleep(Duration::from_secs(delays.next().unwrap_or(15))).await;
        }
        replay::worker(startup_city).await;
    });
    tokio::spawn(runtime::worker(city, engine::Engine::new(pool.clone(), ai)));
    let ready = move || {
        let city = readiness_city.clone();
        async move {
            if matches!(hydrate::ready(&city, &city.pool).await, Ok(true)) {
                axum::http::StatusCode::OK
            } else {
                axum::http::StatusCode::SERVICE_UNAVAILABLE
            }
        }
    };
    let app = intake::router(state)
        .merge(portal::router(pool).layer(axum::Extension(portal::AiStatus::new(ai_status))))
        .route("/readyz", axum::routing::get(ready));
    axum::serve(listener, app)
        .await
        .map_err(|_| "HTTP server stopped")
}
