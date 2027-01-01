use std::env;
#[path = "security.rs"]
mod security;
use axum::response::Response;
pub(super) use security::*;

use argon2::{Argon2, PasswordHash, PasswordHasher, PasswordVerifier, password_hash::SaltString};
use axum::{
    Extension, Json,
    extract::{ConnectInfo, FromRequestParts, State, rejection::JsonRejection},
    http::{HeaderMap, header, request::Parts},
    response::IntoResponse,
};
use std::net::SocketAddr;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Postgres, Transaction};
use tokio::sync::Semaphore;

use super::{Api, Error, RouteId, bank, configured_origin, input, numeric_id, ok, text};

const COOKIE: &str = "__Host-gh_session";
const SESSION_AGE: i64 = 8 * 60 * 60;
static HASH_SLOTS: Semaphore = Semaphore::const_new(2);

#[derive(Serialize, sqlx::FromRow)]
pub(super) struct User {
    #[serde(skip)]
    id: i64,
    #[serde(skip)]
    #[sqlx(default)]
    recent: bool,
    role: String,
    pub(super) bank: Option<String>,
    status: String,
    email: String,
}

impl User {
    pub(super) fn fresh(&self) -> Result<(), Error> {
        if !self.recent {
            return Err(Error(
                axum::http::StatusCode::FORBIDDEN,
                "REAUTH_REQUIRED",
                "Sign out and sign in again to continue.",
            ));
        }
        Ok(())
    }
    pub(super) fn scope(&self) -> Result<Option<&str>, Error> {
        if self.status != "approved" {
            return Err(Error::FORBIDDEN);
        }
        Ok(self.bank.as_deref())
    }

    pub(super) fn officer(&self) -> Result<&str, Error> {
        self.scope()?.ok_or(Error::FORBIDDEN)
    }

    fn admin(&self) -> Result<(), Error> {
        if self.scope()?.is_some() {
            return Err(Error::FORBIDDEN);
        }
        Ok(())
    }
}

pub(super) struct Session {
    pub(super) tx: Transaction<'static, Postgres>,
    pub(super) user: User,
    token: [u8; 32],
}

impl FromRequestParts<PgPool> for Session {
    type Rejection = Error;

    async fn from_request_parts(parts: &mut Parts, pool: &PgPool) -> Result<Self, Error> {
        let hash = session_hash(&parts.headers).ok_or(Error::LOGIN)?;
        let mut tx = pool.begin().await?;
        // A status change waits for already authorized reads and writes to finish.
        let user = sqlx::query_as(
            "SELECT u.id, u.role, u.bank, u.status, u.email, s.created_at > now() - interval '5 minutes' AS recent FROM portal_users u
             JOIN portal_sessions s ON s.user_id = u.id
             WHERE s.token_hash = $1 AND s.expires_at > now() AND s.last_active > now() - interval '15 minutes' AND u.status <> 'suspended'
             FOR SHARE OF u",
        )
        .bind(hash.as_slice())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::LOGIN)?;
        Ok(Self {
            tx,
            user,
            token: hash,
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Credentials {
    email: String,
    password: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Signup {
    bank: String,
    email: String,
    password: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct StatusChange {
    status: String,
}

pub async fn bootstrap(pool: &PgPool) -> Result<(), &'static str> {
    if env::var("PORTAL_ORIGIN")
        .is_ok_and(|value| !value.split(',').all(|part| configured_origin(part.trim())))
    {
        return Err("PORTAL_ORIGIN must list exact HTTPS origins");
    }
    for (email, password, bank) in [
        ("ADMIN_EMAIL", "ADMIN_PASSWORD", None),
        ("BCB_EMAIL", "BCB_PASSWORD", Some("BCB")),
        ("NEON_EMAIL", "NEON_PASSWORD", Some("NEON")),
    ] {
        match (env::var(email), env::var(password)) {
            (Ok(email), Ok(password)) => seed_user(pool, &email, &password, bank).await?,
            (Err(env::VarError::NotPresent), Err(env::VarError::NotPresent)) => (),
            _ => return Err("Each portal bootstrap email needs its matching password"),
        }
    }
    Ok(())
}

pub(crate) async fn seed_user(
    pool: &PgPool,
    address: &str,
    password: &str,
    bank: Option<&str>,
) -> Result<(), &'static str> {
    let address = email(address).map_err(|_| "Invalid portal bootstrap email")?;
    valid_password(password).map_err(|_| "Invalid portal bootstrap password")?;
    let role = if bank.is_some() { "bank" } else { "admin" };
    let seeded = || {
        sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM portal_users WHERE email = $1 AND role = $2
             AND bank IS NOT DISTINCT FROM $3 AND seeded)",
        )
        .bind(&address)
        .bind(role)
        .bind(bank)
        .fetch_one(pool)
    };
    let unavailable = |_| "Could not bootstrap portal accounts";
    if seeded().await.map_err(unavailable)? {
        return Ok(());
    }
    let hash = hash_password(password.to_owned())
        .await
        .map_err(|_| "Could not hash portal bootstrap password")?;
    sqlx::query(
        "INSERT INTO portal_users (email, password_hash, role, bank, status, seeded)
         VALUES ($1, $2, $3, $4, 'approved', true) ON CONFLICT DO NOTHING",
    )
    .bind(&address)
    .bind(hash)
    .bind(role)
    .bind(bank)
    .execute(pool)
    .await
    .map_err(unavailable)?;
    if !seeded().await.map_err(unavailable)? {
        return Err("Portal bootstrap conflicts with an existing account");
    }
    Ok(())
}

fn email(value: &str) -> Result<String, Error> {
    let value = text(value, 254)?;
    let (local, domain) = value.split_once('@').ok_or(Error::INPUT)?;
    if local.is_empty()
        || domain.is_empty()
        || domain.contains('@')
        || !value.bytes().all(|b| b.is_ascii_graphic())
    {
        return Err(Error::INPUT);
    }
    Ok(value.to_ascii_lowercase())
}

fn valid_password(value: &str) -> Result<(), Error> {
    if !(12..=128).contains(&value.len())
        || value.trim().is_empty()
        || passwords::analyzer::is_common_password(value.to_lowercase())
    {
        return Err(Error::INPUT);
    }
    Ok(())
}

fn random<const N: usize>() -> Result<[u8; N], Error> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).map_err(|_| Error::STORAGE)?;
    Ok(bytes)
}

async fn password_work<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, Error> + Send + 'static,
) -> Result<T, Error> {
    let slot = tokio::time::timeout(std::time::Duration::from_secs(3), HASH_SLOTS.acquire())
        .await
        .map_err(|_| Error::BUSY)?
        .map_err(|_| Error::STORAGE)?;
    tokio::task::spawn_blocking(move || {
        let _slot = slot;
        f()
    })
    .await
    .map_err(|_| Error::STORAGE)?
}

async fn hash_password(password: String) -> Result<String, Error> {
    password_work(move || {
        let salt = SaltString::encode_b64(&random::<16>()?).map_err(|_| Error::STORAGE)?;
        Argon2::default()
            .hash_password(password.as_bytes(), &salt)
            .map(|hash| hash.to_string())
            .map_err(|_| Error::STORAGE)
    })
    .await
}

fn session_hash(headers: &HeaderMap) -> Option<[u8; 32]> {
    let mut tokens = headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|cookie| cookie.trim().split_once('='))
        .filter_map(|(name, token)| (name == COOKIE).then_some(token));
    let token = tokens.next()?;
    if token.len() != 64 || !token.bytes().all(|b| b.is_ascii_hexdigit()) || tokens.next().is_some()
    {
        return None;
    }
    Some(Sha256::digest(token.as_bytes()).into())
}

fn cookie(token: &str, age: i64) -> String {
    format!("{COOKIE}={token}; Path=/; HttpOnly; Secure; SameSite=Strict; Max-Age={age}")
}

async fn issue(
    mut tx: Transaction<'static, Postgres>,
    user: User,
    headers: &HeaderMap,
) -> Result<Response, Error> {
    if let Some(previous) = session_hash(headers) {
        sqlx::query("DELETE FROM portal_sessions WHERE token_hash = $1")
            .bind(previous.as_slice())
            .execute(&mut *tx)
            .await?;
    }
    let token = secret()?;
    let digest = Sha256::digest(token.as_bytes());
    sqlx::query("DELETE FROM portal_sessions WHERE expires_at <= now() OR last_active <= now() - interval '15 minutes'")
        .execute(&mut *tx).await?;
    sqlx::query("INSERT INTO portal_sessions (token_hash, user_id, expires_at, browser) VALUES ($1, $2, now() + $3 * interval '1 second', $4)")
        .bind(digest.as_slice()).bind(user.id).bind(SESSION_AGE as f64).bind(browser(headers)).execute(&mut *tx).await?;
    audit(&mut tx, user.id, "Signed in", Some(browser(headers))).await?;
    tx.commit().await?;
    Ok((
        [(header::SET_COOKIE, cookie(&token, SESSION_AGE))],
        Json(user),
    )
        .into_response())
}

fn secret() -> Result<String, Error> {
    let mut token = String::with_capacity(64);
    let hex = b"0123456789abcdef";
    for byte in random::<32>()? {
        token.push(hex[(byte >> 4) as usize] as char);
        token.push(hex[(byte & 15) as usize] as char);
    }
    Ok(token)
}

pub(super) async fn signup(
    State(pool): State<PgPool>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    headers: HeaderMap,
    payload: Result<Json<Signup>, JsonRejection>,
) -> Result<impl IntoResponse, Error> {
    let Signup {
        bank: code,
        email: address,
        password,
    } = input(payload)?;
    limit(&pool, peer).await?;
    if !bank(&code) {
        return Err(Error::INPUT);
    }
    let address = email(&address)?;
    valid_password(&password)?;
    let hash = hash_password(password).await?;
    let mut tx = pool.begin().await?;
    let user = sqlx::query_as(
        "INSERT INTO portal_users (email, password_hash, role, bank, status)
         VALUES ($1, $2, 'bank', $3, 'pending') RETURNING id, role, bank, status, email",
    )
    .bind(address)
    .bind(hash)
    .bind(code)
    .fetch_one(&mut *tx)
    .await?;
    issue(tx, user, &headers).await
}

pub(super) async fn login(
    State(pool): State<PgPool>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    headers: HeaderMap,
    payload: Result<Json<Credentials>, JsonRejection>,
) -> Result<impl IntoResponse, Error> {
    let Credentials {
        email: address,
        password,
    } = input(payload)?;
    limit(&pool, peer).await?;
    let address = email(&address)?;
    if password.is_empty() || password.len() > 128 {
        return Err(Error::LOGIN);
    }
    // Count attempts in PostgreSQL so retries across processes share the same limit.
    let hash = sqlx::query_scalar::<_, String>(
        "UPDATE portal_users SET
           login_attempts = CASE WHEN login_window <= now() - interval '1 minute' THEN 1 ELSE login_attempts + 1 END,
           login_window = CASE WHEN login_window <= now() - interval '1 minute' THEN now() ELSE login_window END
         WHERE email = $1 AND (login_attempts < 10 OR login_window <= now() - interval '1 minute')
         RETURNING password_hash",
    )
    .bind(&address)
    .fetch_optional(&pool)
    .await?;
    let hash = password_work(move || {
        // Missing accounts and exhausted windows must not skip the costly password
        // operation. This dummy output is discarded and never stored as a credential.
        let Some(hash) = hash else {
            Argon2::default()
                .hash_password_into(password.as_bytes(), b"portal-login-pad", &mut [0_u8; 32])
                .map_err(|_| Error::STORAGE)?;
            return Err(Error::LOGIN);
        };
        let phc = PasswordHash::new(&hash).map_err(|_| Error::STORAGE)?;
        Argon2::default()
            .verify_password(password.as_bytes(), &phc)
            .map_err(|_| Error::LOGIN)?;
        Ok(hash)
    })
    .await;
    let hash = match hash {
        Ok(hash) => hash,
        Err(err) => {
            sqlx::query("INSERT INTO portal_auth_events(user_id,event,browser) VALUES ((SELECT id FROM portal_users WHERE email=$1),'Failed sign-in',$2)").bind(&address).bind(browser(&headers)).execute(&pool).await?;
            return Err(err);
        }
    };
    let mut tx = pool.begin().await?;
    let user: User = sqlx::query_as(
        "SELECT id, role, bank, status, email FROM portal_users WHERE email = $1 AND password_hash = $2 FOR SHARE",
    )
    .bind(address)
    .bind(hash)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(Error::LOGIN)?;
    if user.status == "suspended" {
        return Err(Error::FORBIDDEN);
    }
    if let Some(challenge) = begin_login(&mut tx, &headers, user.id).await? {
        tx.commit().await?;
        return Ok(challenge.into_response());
    }
    issue(tx, user, &headers).await
}

pub(super) async fn me(session: Session) -> Json<User> {
    Json(session.user)
}

pub(super) async fn logout(
    State(pool): State<PgPool>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, Error> {
    if let Some(hash) = session_hash(&headers) {
        sqlx::query(
            "WITH removed AS (DELETE FROM portal_sessions WHERE token_hash = $1 RETURNING user_id)
            INSERT INTO portal_auth_events(user_id,event) SELECT user_id,'Signed out' FROM removed",
        )
        .bind(hash.as_slice())
        .execute(&pool)
        .await?;
    }
    Ok(([(header::SET_COOKIE, cookie("", 0))], ok()))
}

pub(super) async fn banks(mut session: Session) -> Api<Value> {
    session.user.admin()?;
    let rows = sqlx::query_scalar::<_, Value>(
        "SELECT jsonb_build_object('id', id, 'bank', bank, 'email', email, 'status', status)
         FROM portal_users WHERE role = 'bank' ORDER BY bank, id",
    )
    .fetch_all(&mut *session.tx)
    .await?;
    Ok(Json(json!({"banks": rows})))
}

pub(super) async fn event_failures(mut session: Session) -> Api<Value> {
    session.user.admin()?;
    let failures = sqlx::query_scalar::<_, Value>(
        "SELECT jsonb_build_object('run_id',e.run_id,'n',e.n,'kind',e.kind,'reason','UNREADABLE_PAYLOAD')
         FROM city_event_quarantine q JOIN city_events e USING (run_id,n)
         ORDER BY e.run_id DESC,e.n DESC LIMIT 100",
    )
    .fetch_all(&mut *session.tx)
    .await?;
    Ok(Json(json!({"failures": failures})))
}

pub(super) async fn change_status(
    mut session: Session,
    path: RouteId,
    payload: Result<Json<StatusChange>, JsonRejection>,
) -> Api<Value> {
    session.user.admin()?;
    session.user.fresh()?;
    let id = numeric_id(path)?;
    let StatusChange { status } = input(payload)?;
    if !matches!(status.as_str(), "approved" | "suspended") {
        return Err(Error::INPUT);
    }
    let bank = sqlx::query_scalar::<_, Value>(
        "UPDATE portal_users SET status = $2 WHERE id = $1 AND role = 'bank'
         RETURNING jsonb_build_object('id', id, 'bank', bank, 'email', email, 'status', status)",
    )
    .bind(id)
    .bind(&status)
    .fetch_optional(&mut *session.tx)
    .await?
    .ok_or(Error::MISSING)?;
    audit(
        &mut session.tx,
        id,
        if status == "suspended" {
            "Access suspended"
        } else {
            "Access approved"
        },
        None,
    )
    .await?;
    if status == "suspended" {
        sqlx::query("DELETE FROM portal_challenges WHERE user_id=$1")
            .bind(id)
            .execute(&mut *session.tx)
            .await?;
        sqlx::query("DELETE FROM portal_sessions WHERE user_id = $1")
            .bind(id)
            .execute(&mut *session.tx)
            .await?;
    }
    session.tx.commit().await?;
    Ok(Json(bank))
}
