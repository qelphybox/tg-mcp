//! The `auth` module: this server is its own OAuth 2.1 authorization server
//! (ADR-0003), and the resource server check in front of `/mcp`.
//!
//! Discovery: `/mcp` → 401 + `WWW-Authenticate: Bearer resource_metadata=…` →
//! protected-resource metadata (RFC 9728) → authorization-server metadata
//! (RFC 8414) → `/register` (RFC 7591) → `/authorize` + Login flow → `/token`.
//! `/revoke` (RFC 7009) ends a Grant and logs its Telegram session out.

pub(crate) mod authorize;
pub mod clients;
mod flows;
mod forget;
pub(crate) mod pages;
mod pkce;
mod qr;
pub mod rate_limit;
mod revoke;
mod token;

use std::sync::Arc;

use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Request, State},
    http::{HeaderValue, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::json;

use self::{
    clients::ClientRegistry,
    flows::Flows,
    rate_limit::{Endpoint, OAuthLimits, RateLimiter},
};
use crate::{
    bots::Bots,
    links::MediaLinks,
    scope::{Scope, Scopes, Writes},
    serverless::Serverless,
    sessions::{GrantId, SessionKey, Vault, VaultError},
    tg::{Connector, Login, Telegram, TgError},
};

/// `scopes_supported` of both metadata documents: the Scopes the operator's
/// switch allows (`read draft bots write`, `read draft` or `read`).
fn scopes_supported(writes: Writes) -> Vec<&'static str> {
    writes.offered().map(Scope::as_str).collect()
}

pub struct AuthState {
    /// `scheme://host[:port]` of the public URL, no trailing slash. Also the issuer.
    pub base_url: String,
    pub vault: Arc<Vault>,
    pub clients: ClientRegistry,
    pub login: Arc<dyn Login>,
    pub connector: Arc<dyn Connector>,
    /// Media links: revoking a Grant ends them, and `/media/{ticket}` serves them.
    pub links: Arc<MediaLinks>,
    /// `TG_MCP_WRITES` (ADR-0011): how far Grants may write. Below `on`,
    /// Consent offers nothing above the switch and every Grant works at most
    /// at its level while it stays there.
    pub writes: Writes,
    /// Bot tokens (#219): Connect links, the paste page's Serverless client.
    pub bots: Arc<Bots>,
    flows: Flows,
    rate_limiter: RateLimiter,
}

impl AuthState {
    pub fn new(
        base_url: String,
        vault: Arc<Vault>,
        clients: ClientRegistry,
        login: Arc<dyn Login>,
        connector: Arc<dyn Connector>,
        links: Arc<MediaLinks>,
        limits: OAuthLimits,
    ) -> Self {
        let base_url = base_url.trim_end_matches('/').to_string();
        let bots = Arc::new(Bots::new(&base_url, vault.clone(), Serverless::telegram()));
        Self {
            bots,
            base_url,
            vault,
            clients,
            login,
            connector,
            links,
            writes: Writes::On,
            flows: Flows::new(
                limits.max_pending_logins,
                limits.max_pending_logins_per_client,
            ),
            rate_limiter: RateLimiter::new(limits),
        }
    }

    /// The operator's switch: `drafts` for a drafts-only server, `off` for a
    /// read-only one.
    pub fn with_writes(mut self, writes: Writes) -> Self {
        self.writes = writes;
        self
    }

    /// Check bot tokens with `serverless` instead of Telegram's (tests, the
    /// acceptance harness's Fake world).
    pub fn with_serverless(mut self, serverless: Serverless) -> Self {
        self.bots = Arc::new(Bots::new(&self.base_url, self.vault.clone(), serverless));
        self
    }

    /// How many Login flows are pending: a number for the `stats` line.
    pub fn pending_logins(&self) -> usize {
        self.flows.pending()
    }

    /// Served over https: cookies are `Secure`.
    pub(crate) fn is_https(&self) -> bool {
        self.base_url.starts_with("https://")
    }

    fn mcp_url(&self) -> String {
        format!("{}/mcp", self.base_url)
    }

    fn resource_metadata_url(&self) -> String {
        format!("{}/.well-known/oauth-protected-resource/mcp", self.base_url)
    }

    /// RFC 8707 `resource`: we only issue Tokens for our own MCP endpoint.
    fn is_our_resource(&self, resource: &str) -> bool {
        let resource = resource.trim_end_matches('/');
        resource == self.mcp_url() || resource == self.base_url
    }
}

/// Sweep expired Login flows and Media links every minute, for
/// as long as the server lives.
pub fn spawn_flow_sweeper(auth: &Arc<AuthState>) {
    let auth = Arc::downgrade(auth);
    tokio::spawn(async move {
        let mut every = tokio::time::interval(std::time::Duration::from_secs(60));
        loop {
            every.tick().await;
            let Some(auth) = auth.upgrade() else { return };
            let swept = auth.flows.sweep();
            if !swept.is_empty() {
                tracing::info!(swept = swept.len(), "abandoned logins dropped");
            }
            for login in swept {
                forget::log_out_abandoned(&auth, &login).await;
            }
            let links = auth.links.sweep();
            if links > 0 {
                tracing::info!(links, "expired media links dropped");
            }
            let connect = auth.bots.links.sweep();
            if connect > 0 {
                tracing::info!(links = connect, "expired connect links dropped");
            }
        }
    });
}

/// Who is calling `/mcp`: set by [`require_bearer`] on every request, read by tools.
#[derive(Clone)]
pub struct Caller {
    pub grant_id: GrantId,
    /// The Grant's Account: what the duplicate guard of sends counts by.
    pub account_id: i64,
    /// The Grant's Scopes: which tools this caller sees and may call.
    pub scopes: Scopes,
    pub telegram: Arc<dyn Telegram>,
    /// The Grant's Session key, for the bot tools (#219): what seals its bot
    /// tokens and what a Connect link holds. In memory for the request only.
    pub session_key: Option<SessionKey>,
}

/// All OAuth endpoints and Login flow pages. Only the anonymous OAuth endpoints are
/// rate limited: the Login flow pages are polled by the page and need its cookie.
pub fn router(auth: Arc<AuthState>) -> Router {
    let limited =
        |endpoint| middleware::from_fn_with_state((auth.clone(), endpoint), rate_limit::limit);
    Router::new()
        .route(
            "/.well-known/oauth-protected-resource",
            get(protected_resource),
        )
        .route(
            "/.well-known/oauth-protected-resource/mcp",
            get(protected_resource),
        )
        .route(
            "/.well-known/oauth-authorization-server",
            get(authorization_server),
        )
        .route(
            "/register",
            post(register).route_layer(limited(Endpoint::Register)),
        )
        .route(
            "/token",
            post(token::token).route_layer(limited(Endpoint::Token)),
        )
        .route(
            "/revoke",
            post(revoke::revoke).route_layer(limited(Endpoint::Revoke)),
        )
        .route(
            "/authorize",
            get(authorize::authorize).route_layer(limited(Endpoint::Authorize)),
        )
        .route(
            "/forget",
            // Only starting is limited (it opens a Telegram connection);
            // `.get` after `route_layer` stays outside it.
            post(forget::start)
                .route_layer(limited(Endpoint::Forget))
                .get(forget::page),
        )
        .route(
            "/login/{id}/forget",
            get(forget::review).post(forget::decide),
        )
        .route("/login/{id}", get(authorize::login_page))
        .route("/login/{id}/status", get(authorize::login_status))
        .route(
            "/login/{id}/password",
            get(authorize::password_page).post(authorize::password_submit),
        )
        .route(
            "/login/{id}/consent",
            get(authorize::consent_page).post(authorize::consent_submit),
        )
        .route("/login/assets/login.js", get(login_js))
        .route("/login/assets/pattern.svg", get(pattern_svg))
        .route("/login/assets/unbounded.woff2", get(unbounded_woff2))
        .route("/login/assets/golos-text.woff2", get(golos_woff2))
        .layer(DefaultBodyLimit::max(16 * 1024))
        .with_state(auth)
}

/// Middleware for `/mcp`: a valid access Token or 401 with discovery pointers.
pub async fn require_bearer(
    State(auth): State<Arc<AuthState>>,
    mut request: Request,
    next: Next,
) -> Response {
    let token = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| {
            let (scheme, token) = value.split_once(' ')?;
            scheme.eq_ignore_ascii_case("bearer").then(|| token.trim())
        });
    let Some(token) = token else {
        return unauthorized(&auth, None);
    };
    let grant = match auth.vault.open(token).await {
        Ok(grant) => grant,
        Err(VaultError::InvalidToken) => return unauthorized(&auth, Some("invalid_token")),
        Err(err) => {
            tracing::error!(error = %err, "opening grant failed");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    };
    let grant_id = grant.grant_id.clone();
    let account_id = grant.account_id;
    let session_key = grant.session_key();
    // Stored as granted; no higher than the operator's switch while it stays there.
    let scopes = grant.scopes.under(auth.writes);
    let telegram = match auth.connector.connect(grant).await {
        Ok(telegram) => telegram,
        Err(err @ TgError::BadSession(_)) => {
            // Ended in Telegram (Active sessions) or unreadable: that is permanent, so
            // the Grant goes too, and the client has to log in again.
            tracing::warn!(grant_id = %grant_id, error = %err, "grant has a dead telegram session, deleting it");
            auth.links.revoke_grant(&grant_id);
            auth.bots.links.revoke_grant(&grant_id);
            if let Err(err) = auth.vault.delete_grant(&grant_id).await {
                tracing::error!(grant_id = %grant_id, error = %err, "deleting dead grant failed");
            }
            return unauthorized(&auth, Some("invalid_token"));
        }
        Err(err) => {
            tracing::warn!(grant_id = %grant_id, error = %err, "connecting to telegram failed");
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        }
    };
    request.extensions_mut().insert(Caller {
        grant_id,
        account_id,
        scopes,
        telegram,
        session_key: Some(session_key),
    });
    next.run(request).await
}

fn unauthorized(auth: &AuthState, error: Option<&str>) -> Response {
    let mut challenge = format!(
        r#"Bearer resource_metadata="{}""#,
        auth.resource_metadata_url()
    );
    if let Some(error) = error {
        challenge.push_str(&format!(r#", error="{error}""#));
    }
    let mut response = (
        StatusCode::UNAUTHORIZED,
        Json(json!({ "error": error.unwrap_or("unauthorized") })),
    )
        .into_response();
    response.headers_mut().insert(
        header::WWW_AUTHENTICATE,
        HeaderValue::from_str(&challenge).expect("ascii challenge"),
    );
    response
}

async fn protected_resource(State(auth): State<Arc<AuthState>>) -> Response {
    Json(json!({
        "resource": auth.mcp_url(),
        "authorization_servers": [auth.base_url],
        "bearer_methods_supported": ["header"],
        "scopes_supported": scopes_supported(auth.writes),
        "resource_name": "Telegram (unofficial)",
    }))
    .into_response()
}

async fn authorization_server(State(auth): State<Arc<AuthState>>) -> Response {
    let base = &auth.base_url;
    Json(json!({
        "issuer": base,
        "authorization_endpoint": format!("{base}/authorize"),
        "token_endpoint": format!("{base}/token"),
        "revocation_endpoint": format!("{base}/revoke"),
        "revocation_endpoint_auth_methods_supported": ["none"],
        "registration_endpoint": format!("{base}/register"),
        "response_types_supported": ["code"],
        "grant_types_supported": ["authorization_code", "refresh_token"],
        "code_challenge_methods_supported": ["S256"],
        "token_endpoint_auth_methods_supported": ["none"],
        "scopes_supported": scopes_supported(auth.writes),
        "authorization_response_iss_parameter_supported": true,
    }))
    .into_response()
}

#[derive(Debug, Deserialize)]
struct RegisterRequest {
    #[serde(default)]
    redirect_uris: Vec<String>,
    client_name: Option<String>,
    token_endpoint_auth_method: Option<String>,
    grant_types: Option<Vec<String>>,
    response_types: Option<Vec<String>>,
}

async fn register(State(auth): State<Arc<AuthState>>, body: Json<RegisterRequest>) -> Response {
    let Json(req) = body;
    let bad = |error: &str, description: &str| {
        (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": error, "error_description": description })),
        )
            .into_response()
    };
    if req
        .token_endpoint_auth_method
        .as_deref()
        .is_some_and(|m| m != "none")
    {
        return bad(
            "invalid_client_metadata",
            "only public clients (token_endpoint_auth_method=none) are supported",
        );
    }
    if req
        .grant_types
        .iter()
        .flatten()
        .any(|g| g != "authorization_code" && g != "refresh_token")
    {
        return bad(
            "invalid_client_metadata",
            "grant_types may only be authorization_code and refresh_token",
        );
    }
    if req.response_types.iter().flatten().any(|r| r != "code") {
        return bad("invalid_client_metadata", "response_types may only be code");
    }
    match auth
        .clients
        .register(req.client_name.as_deref(), &req.redirect_uris)
        .await
    {
        Ok(client) => (
            StatusCode::CREATED,
            Json(json!({
                "client_id": client.id,
                "client_name": client.name,
                "redirect_uris": client.redirect_uris,
                "grant_types": ["authorization_code", "refresh_token"],
                "response_types": ["code"],
                "token_endpoint_auth_method": "none",
            })),
        )
            .into_response(),
        Err(clients::RegisterError::InvalidRedirectUri(msg)) => bad("invalid_redirect_uri", &msg),
        Err(clients::RegisterError::InvalidMetadata(msg)) => bad("invalid_client_metadata", &msg),
        Err(clients::RegisterError::Database(err)) => {
            tracing::error!(error = %err, "client registration failed");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

/// A file embedded in the binary (the pages' wallpaper pattern and fonts, the
/// server's icon): never changes within a release, so cached for a day.
pub(crate) fn static_asset(content_type: &'static str, body: &'static [u8]) -> Response {
    (
        [
            (header::CONTENT_TYPE, content_type),
            (header::CACHE_CONTROL, "public, max-age=86400"),
        ],
        body,
    )
        .into_response()
}

async fn pattern_svg() -> Response {
    static_asset("image/svg+xml", include_bytes!("../../assets/pattern.svg"))
}

async fn unbounded_woff2() -> Response {
    static_asset(
        "font/woff2",
        include_bytes!("../../assets/fonts/unbounded.woff2"),
    )
}

async fn golos_woff2() -> Response {
    static_asset(
        "font/woff2",
        include_bytes!("../../assets/fonts/golos-text.woff2"),
    )
}

async fn login_js() -> Response {
    (
        [
            (header::CONTENT_TYPE, "text/javascript; charset=utf-8"),
            (header::CACHE_CONTROL, "no-cache"),
        ],
        pages::LOGIN_JS,
    )
        .into_response()
}
