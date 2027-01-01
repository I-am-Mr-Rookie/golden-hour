mod intake;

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
    let url = reqwest::Url::parse(&city_url).map_err(|_| "CITY_URL must be an HTTP URL")?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.has_host()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err("CITY_URL must be an HTTP URL without credentials, query, or fragment");
    }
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
        .max_connections(5)
        .acquire_timeout(Duration::from_secs(2))
        .connect_with(database_options)
        .await
        .map_err(|_| "could not connect to PostgreSQL")?;
    sqlx::migrate!()
        .run(&pool)
        .await
        .map_err(|_| "could not apply database migrations")?;
    let state = State {
        pool,
        source: Source {
            city_url,
            city_instance,
        },
        key: Arc::from(key.into_bytes()),
    };
    let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::UNSPECIFIED, port))
        .await
        .map_err(|_| "could not bind PORT")?;
    axum::serve(listener, intake::router(state))
        .await
        .map_err(|_| "HTTP server stopped")
}
