use super::*;
use axum::{Extension, extract::ConnectInfo};
use std::net::SocketAddr;
use webauthn_rs::prelude::*;

pub(super) async fn limit(
    pool: &PgPool,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
) -> Result<(), Error> {
    // Only trust the socket. Proxies must apply their own client limits at the edge.
    let peer = peer
        .map(|Extension(addr)| addr.0.ip().to_canonical().to_string())
        .unwrap_or_else(|| "unknown".into());
    sqlx::query("DELETE FROM portal_ip_limits WHERE started <= now()-interval '1 minute'")
        .execute(pool)
        .await?;
    let accepted = sqlx::query(
        "INSERT INTO portal_ip_limits(peer) VALUES ($1)
        ON CONFLICT(peer) DO UPDATE SET attempts=portal_ip_limits.attempts+1 WHERE portal_ip_limits.attempts < 60",
    )
    .bind(peer)
    .execute(pool)
    .await?;
    if accepted.rows_affected() == 0 {
        return Err(Error::BUSY);
    }
    Ok(())
}

pub(super) fn browser(headers: &HeaderMap) -> &'static str {
    let ua = headers
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    for (marker, label) in [
        ("Edg/", "Edge"),
        ("Firefox/", "Firefox"),
        ("Chrome/", "Chrome"),
        ("Safari/", "Safari"),
    ] {
        if ua.contains(marker) {
            return label;
        }
    }
    "Other"
}

pub(super) async fn audit(
    tx: &mut Transaction<'_, Postgres>,
    id: i64,
    event: &str,
    browser: Option<&str>,
) -> Result<(), Error> {
    sqlx::query("INSERT INTO portal_auth_events(user_id,event,browser) VALUES($1,$2,$3)")
        .bind(id)
        .bind(event)
        .bind(browser)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

pub(in super::super) async fn activity(mut session: Session) -> Api<Value> {
    sqlx::query(
        "UPDATE portal_sessions SET last_active=GREATEST(last_active,now()) WHERE token_hash=$1",
    )
    .bind(session.token.as_slice())
    .execute(&mut *session.tx)
    .await?;
    session.tx.commit().await?;
    Ok(ok())
}

pub(in super::super) async fn security(mut session: Session) -> Api<Value> {
    let info=sqlx::query_scalar::<_,Value>("SELECT jsonb_build_object(
        'enrolled',passkey IS NOT NULL,
        'sessions',COALESCE((SELECT jsonb_agg(jsonb_build_object('current',token_hash=$2,'browser',browser,'last',last_active) ORDER BY last_active DESC)
           FROM portal_sessions WHERE user_id=$1 AND expires_at>now() AND last_active>now()-interval '15 minutes'),'[]'),
        'events', COALESCE((SELECT jsonb_agg(e) FROM (SELECT event,browser,happened_at FROM portal_auth_events WHERE user_id=$1 ORDER BY happened_at DESC LIMIT 10) e),'[]'),
        'warning',(SELECT count(*) >= 5 FROM portal_auth_events WHERE user_id=$1 AND event IN ('Failed sign-in','Failed passkey','Failed recovery') AND happened_at>now()-interval '15 minutes')
        ) FROM portal_users WHERE id=$1").bind(session.user.id).bind(session.token.as_slice()).fetch_one(&mut *session.tx).await?;
    Ok(Json(info))
}

async fn revoke_others(s: &mut Session) -> Result<(), Error> {
    sqlx::query("DELETE FROM portal_sessions WHERE user_id=$1 AND token_hash<>$2")
        .bind(s.user.id)
        .bind(s.token.as_slice())
        .execute(&mut *s.tx)
        .await?;
    audit(&mut s.tx, s.user.id, "Other sessions ended", None).await
}

pub(in super::super) async fn revoke(mut s: Session) -> Api<Value> {
    s.user.fresh()?;
    revoke_others(&mut s).await?;
    s.tx.commit().await?;
    Ok(ok())
}

pub(in super::super) async fn recovery_code(mut s: Session) -> Api<Value> {
    s.user.fresh()?;
    let code = secret()?;
    sqlx::query("UPDATE portal_users SET recovery_hash=$1 WHERE id=$2")
        .bind(Sha256::digest(code.as_bytes()).as_slice())
        .bind(s.user.id)
        .execute(&mut *s.tx)
        .await?;
    audit(&mut s.tx, s.user.id, "Recovery code replaced", None).await?;
    s.tx.commit().await?;
    Ok(Json(json!({"code":code})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in super::super) struct Recovery {
    email: String,
    code: String,
    password: String,
}

pub(in super::super) async fn recover(
    State(pool): State<PgPool>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    headers: HeaderMap,
    payload: Result<Json<Recovery>, JsonRejection>,
) -> Api<Value> {
    let data = input(payload)?;
    limit(&pool, peer).await?;
    let address = email(&data.email)?;
    valid_password(&data.password)?;
    let code = data.code.trim();
    if code.len() != 64 || !code.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(Error::LOGIN);
    }
    let hash = hash_password(data.password).await?;
    let mut tx = pool.begin().await?;
    let Some(id) = sqlx::query_scalar::<_, i64>(
        "UPDATE portal_users SET password_hash=$1,recovery_hash=NULL,login_attempts=0
        WHERE email=$2 AND recovery_hash=$3 AND status<>'suspended' RETURNING id",
    )
    .bind(hash)
    .bind(&address)
    .bind(Sha256::digest(code.as_bytes()).as_slice())
    .fetch_optional(&mut *tx)
    .await?
    else {
        sqlx::query("INSERT INTO portal_auth_events(user_id,event,browser) VALUES ((SELECT id FROM portal_users WHERE email=$1),'Failed recovery',$2)")
            .bind(&address)
            .bind(browser(&headers))
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        return Err(Error::LOGIN);
    };
    sqlx::query("DELETE FROM portal_sessions WHERE user_id=$1")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM portal_challenges WHERE user_id=$1")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    audit(&mut tx, id, "Password reset", Some(browser(&headers))).await?;
    tx.commit().await?;
    Ok(ok())
}

// The portal middleware already checked this exact origin against PORTAL_ORIGIN.
fn relying_party(headers: &HeaderMap) -> Result<(&str, Webauthn), Error> {
    let origin = headers
        .get(header::ORIGIN)
        .and_then(|v| v.to_str().ok())
        .ok_or(Error::ORIGIN)?;
    let url = Url::parse(origin).map_err(|_| Error::ORIGIN)?;
    let rp = WebauthnBuilder::new(url.domain().ok_or(Error::ORIGIN)?, &url)
        .map_err(|_| Error::ORIGIN)?
        .rp_name("Golden Hour")
        .build()
        .map_err(|_| Error::ORIGIN)?;
    Ok((origin, rp))
}

async fn challenge(
    tx: &mut Transaction<'_, Postgres>,
    id: i64,
    session: Option<&[u8]>,
    origin: &str,
    state: impl Serialize,
    options: impl Serialize,
) -> Api<Value> {
    sqlx::query("DELETE FROM portal_challenges WHERE expires_at<=now()")
        .execute(&mut **tx)
        .await?;
    let key=sqlx::query_scalar::<_,String>("INSERT INTO portal_challenges(user_id,registration_session,origin,state) VALUES($1,$2,$3,$4) RETURNING id")
        .bind(id).bind(session).bind(origin).bind(sqlx::types::Json(state)).fetch_one(&mut **tx).await?;
    Ok(Json(json!({"id":key,"options":options})))
}

pub(in super::super) async fn enroll(mut s: Session, headers: HeaderMap) -> Api<Value> {
    s.user.fresh()?;
    s.user.scope()?;
    if sqlx::query_scalar::<_, bool>(
        "SELECT passkey IS NOT NULL FROM portal_users WHERE id=$1",
    )
    .bind(s.user.id)
    .fetch_one(&mut *s.tx)
    .await?
    {
        return Err(Error::FORBIDDEN);
    }
    let (origin, rp) = relying_party(&headers)?;
    let (options, state) = rp
        .start_passkey_registration(
            Uuid::from_bytes(random()?),
            &s.user.email,
            &s.user.email,
            None,
        )
        .map_err(|_| Error::INPUT)?;
    let result = challenge(&mut s.tx, s.user.id, Some(&s.token), origin, state, options).await?;
    s.tx.commit().await?;
    Ok(result)
}

#[derive(Deserialize)]
pub(in super::super) struct Proof<T> {
    id: String,
    credential: T,
}

pub(in super::super) async fn finish_enroll(
    mut s: Session,
    headers: HeaderMap,
    payload: Result<Json<Proof<RegisterPublicKeyCredential>>, JsonRejection>,
) -> Api<Value> {
    s.user.fresh()?;
    s.user.scope()?;
    let data = input(payload)?;
    let (origin, rp) = relying_party(&headers)?;
    let state=sqlx::query_scalar::<_,sqlx::types::Json<PasskeyRegistration>>("DELETE FROM portal_challenges WHERE id=$1 AND registration_session=$2 AND origin=$3 AND expires_at>now() RETURNING state")
        .bind(data.id).bind(s.token.as_slice()).bind(origin).fetch_optional(&mut *s.tx).await?.ok_or(Error::LOGIN)?;
    let Ok(key) = rp.finish_passkey_registration(&data.credential, &state) else {
        s.tx.commit().await?;
        return Err(Error::LOGIN);
    };
    if sqlx::query("UPDATE portal_users SET passkey=$1 WHERE id=$2 AND passkey IS NULL")
        .bind(sqlx::types::Json(key))
        .bind(s.user.id)
        .execute(&mut *s.tx)
        .await?
        .rows_affected()
        != 1
    {
        return Err(Error::FORBIDDEN);
    }
    revoke_others(&mut s).await?;
    audit(&mut s.tx, s.user.id, "Passkey enabled", None).await?;
    s.tx.commit().await?;
    Ok(ok())
}

pub(super) async fn begin_login(
    tx: &mut Transaction<'_, Postgres>,
    headers: &HeaderMap,
    id: i64,
) -> Result<Option<Json<Value>>, Error> {
    let Some(key) = sqlx::query_scalar::<_, Option<sqlx::types::Json<Passkey>>>(
        "SELECT passkey FROM portal_users WHERE id=$1",
    )
    .bind(id)
    .fetch_one(&mut **tx)
    .await?
    else {
        return Ok(None);
    };
    let (origin, rp) = relying_party(headers)?;
    let (options, state) = rp
        .start_passkey_authentication(&[key.0])
        .map_err(|_| Error::LOGIN)?;
    challenge(tx, id, None, origin, state, options)
        .await
        .map(Some)
}

pub(in super::super) async fn finish_login(
    State(pool): State<PgPool>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    headers: HeaderMap,
    payload: Result<Json<Proof<PublicKeyCredential>>, JsonRejection>,
) -> Result<Response, Error> {
    let data = input(payload)?;
    limit(&pool, peer).await?;
    let (origin, rp) = relying_party(&headers)?;
    let mut tx = pool.begin().await?;
    let user:User=sqlx::query_as("SELECT id,role,bank,status,email FROM portal_users WHERE id=(SELECT user_id FROM portal_challenges WHERE id=$1 AND registration_session IS NULL AND origin=$2)
        AND status='approved' AND passkey IS NOT NULL FOR UPDATE").bind(&data.id).bind(origin).fetch_optional(&mut *tx).await?.ok_or(Error::LOGIN)?;
    let state = sqlx::query_scalar::<_, sqlx::types::Json<PasskeyAuthentication>>(
        "DELETE FROM portal_challenges WHERE id=$1 AND expires_at>now() RETURNING state",
    )
    .bind(data.id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(Error::LOGIN)?;
    let Ok(result) = rp.finish_passkey_authentication(&data.credential, &state) else {
        audit(&mut tx, user.id, "Failed passkey", Some(browser(&headers))).await?;
        tx.commit().await?;
        return Err(Error::LOGIN);
    };
    let mut key = sqlx::query_scalar::<_, sqlx::types::Json<Passkey>>(
        "SELECT passkey FROM portal_users WHERE id=$1",
    )
    .bind(user.id)
    .fetch_one(&mut *tx)
    .await?;
    key.update_credential(&result).ok_or(Error::LOGIN)?;
    sqlx::query("UPDATE portal_users SET passkey=$1 WHERE id=$2")
        .bind(key)
        .bind(user.id)
        .execute(&mut *tx)
        .await?;
    issue(tx, user, &headers).await
}
