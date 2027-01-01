#[path = "portal/auth.rs"]
mod auth;
#[path = "portal/records.rs"]
mod records;

use std::{env, sync::Arc};

use axum::{
    Extension, Json, Router,
    extract::{
        DefaultBodyLimit, Path, Request, State,
        rejection::{JsonRejection, PathRejection},
    },
    http::{HeaderMap, Method, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, patch, post, put},
};
use serde_json::{Value, json};
use sqlx::PgPool;

pub use auth::bootstrap;
#[cfg(test)]
#[allow(unused_imports, reason = "used in tests/portal.rs")]
pub(crate) use auth::seed_user;
pub use records::store_documents;

/// Sanitized configuration status from the AI client, never provider responses.
#[derive(Clone)]
pub struct AiStatus(Arc<Value>);

impl AiStatus {
    pub fn new(status: Value) -> Self {
        Self(Arc::new(status))
    }
}

pub fn router(pool: PgPool) -> Router {
    router_for_origin(pool, env::var("PORTAL_ORIGIN").ok())
}

pub(crate) fn router_for_origin(pool: PgPool, origin: Option<String>) -> Router {
    let origins: Arc<[String]> = origin
        .iter()
        .flat_map(|value| value.split(','))
        .map(str::trim)
        .filter(|origin| configured_origin(origin))
        .map(str::to_owned)
        .collect::<Vec<_>>()
        .into();
    let api = Router::new()
        .route("/login", post(auth::login))
        .route("/signup", post(auth::signup))
        .route("/me", get(auth::me))
        .route("/logout", post(auth::logout))
        .route("/banks", get(auth::banks))
        .route("/ai/status", get(ai_status))
        .route("/banks/{id}", patch(auth::change_status))
        .route("/event-failures", get(auth::event_failures))
        .route("/cases", get(records::cases))
        .route("/cases/{id}", get(records::case))
        .route("/cases/{id}/corrections", post(records::correct))
        .route("/notices", get(records::notices).post(records::add_notice))
        .route(
            "/notices/{id}",
            put(records::replace_notice).delete(records::delete_notice),
        )
        .route("/documents", get(records::documents))
        .fallback(|| async { Error::MISSING })
        .method_not_allowed_fallback(|| async {
            Error(
                StatusCode::METHOD_NOT_ALLOWED,
                "METHOD_NOT_ALLOWED",
                "This route does not accept that method.",
            )
        })
        .layer(DefaultBodyLimit::max(16 * 1024))
        .layer(middleware::from_fn_with_state(origins, protect))
        .with_state(pool);
    Router::new().nest("/api", api)
}

async fn ai_status(
    session: auth::Session,
    status: Option<Extension<AiStatus>>,
) -> Result<Response, Error> {
    session.user.admin()?;
    let Extension(AiStatus(status)) = status.ok_or(Error(
        StatusCode::SERVICE_UNAVAILABLE,
        "AI_STATUS_UNAVAILABLE",
        "AI configuration status is not available.",
    ))?;
    Ok(Json(status.as_ref()).into_response())
}

fn configured_origin(origin: &str) -> bool {
    reqwest::Url::parse(origin)
        .is_ok_and(|url| url.scheme() == "https" && url.origin().ascii_serialization() == origin)
}

fn origin_allowed(headers: &HeaderMap, origins: &[String]) -> bool {
    let mut values = headers.get_all(header::ORIGIN).iter();
    values.next().is_some_and(|value| {
        origins
            .iter()
            .any(|origin| value.as_bytes() == origin.as_bytes())
    }) && values.next().is_none()
        && headers
            .get_all("sec-fetch-site")
            .iter()
            .all(|value| value.as_bytes() == b"same-origin")
}

async fn protect(State(origins): State<Arc<[String]>>, req: Request, next: Next) -> Response {
    let mut response = if matches!(*req.method(), Method::GET | Method::HEAD)
        || origin_allowed(req.headers(), &origins)
    {
        next.run(req).await
    } else {
        Error::ORIGIN.into_response()
    };
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    response.headers_mut().insert(
        header::X_CONTENT_TYPE_OPTIONS,
        header::HeaderValue::from_static("nosniff"),
    );
    response
}

pub(super) type Api<T> = Result<Json<T>, Error>;
type RouteId = Result<Path<String>, PathRejection>;

fn route_id(path: RouteId) -> Result<String, Error> {
    let Path(id) = path.map_err(|_| Error::MISSING)?;
    if id.contains('\0') {
        return Err(Error::MISSING);
    }
    Ok(id)
}

fn numeric_id(path: RouteId) -> Result<i64, Error> {
    route_id(path)?
        .parse::<i64>()
        .ok()
        .filter(|id| *id > 0)
        .ok_or(Error::MISSING)
}

#[derive(Debug)]
pub(super) struct Error(StatusCode, &'static str, &'static str);

impl Error {
    const INPUT: Self = Self(
        StatusCode::BAD_REQUEST,
        "INVALID_VALUE",
        "Check the fields and try again.",
    );
    const LOGIN: Self = Self(
        StatusCode::UNAUTHORIZED,
        "SIGN_IN_REQUIRED",
        "Sign in to continue.",
    );
    const FORBIDDEN: Self = Self(
        StatusCode::FORBIDDEN,
        "FORBIDDEN",
        "Your portal account cannot access this.",
    );
    const ORIGIN: Self = Self(
        StatusCode::FORBIDDEN,
        "ORIGIN_DENIED",
        "Send this request from the portal.",
    );
    const MISSING: Self = Self(
        StatusCode::NOT_FOUND,
        "NOT_FOUND",
        "This record is not available.",
    );
    const CONFLICT: Self = Self(
        StatusCode::CONFLICT,
        "CONFLICT",
        "An account already uses this email or approved bank.",
    );
    const BUSY: Self = Self(
        StatusCode::TOO_MANY_REQUESTS,
        "TRY_AGAIN",
        "Wait a moment and try again.",
    );
    const STORAGE: Self = Self(
        StatusCode::SERVICE_UNAVAILABLE,
        "UNAVAILABLE",
        "The portal could not complete the request. Try again.",
    );
}

impl From<sqlx::Error> for Error {
    fn from(err: sqlx::Error) -> Self {
        if err
            .as_database_error()
            .is_some_and(|err| err.is_unique_violation())
        {
            Self::CONFLICT
        } else {
            Self::STORAGE
        }
    }
}

impl IntoResponse for Error {
    fn into_response(self) -> Response {
        (self.0, Json(json!({"error": self.1, "message": self.2}))).into_response()
    }
}

fn input<T>(payload: Result<Json<T>, JsonRejection>) -> Result<T, Error> {
    payload.map(|Json(value)| value).map_err(|err| {
        if err.status() == StatusCode::PAYLOAD_TOO_LARGE {
            Error(
                err.status(),
                "BODY_TOO_LARGE",
                "The request body is too large.",
            )
        } else {
            Error(
                StatusCode::BAD_REQUEST,
                "INVALID_BODY",
                "Send a JSON object with the required fields.",
            )
        }
    })
}

fn text(value: &str, max: usize) -> Result<&str, Error> {
    let value = value.trim();
    if value.is_empty() || value.len() > max || value.contains('\0') {
        return Err(Error::INPUT);
    }
    Ok(value)
}

fn bank(code: &str) -> bool {
    matches!(code, "BCB" | "DOEL" | "NEON" | "OHB" | "SKY")
}

fn ok() -> Json<Value> {
    Json(json!({"ok": true}))
}
