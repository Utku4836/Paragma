//! Hosted-capable, opt-in memory transport. Runs behind an HTTPS reverse
//! proxy; the local stdio MCP process and ordinary CLI stay independent.
mod auth;
mod binding;
pub(crate) mod file_exchange;
mod github;
mod idle;
pub mod local;
mod onboard;
mod policy;
mod rpc;
mod sealed;
mod store;
mod transport;

use anyhow::{Context, Result, ensure};
use axum::{
    Router,
    body::Bytes,
    extract::{DefaultBodyLimit, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

struct Server {
    config_path: PathBuf,
    initial: auth::Config,
    active: AtomicUsize,
    idle: idle::Idle,
}

const MAX_MESSAGE: usize = 300 * 1024;
const MAX_ACTIVE: usize = 16;
const VERSION_KEY: &str = "io.modelcontextprotocol/protocolVersion";

struct InFlight(Arc<Server>);
impl Drop for InFlight {
    fn drop(&mut self) {
        self.0.active.fetch_sub(1, Ordering::Release);
    }
}

pub fn initialize(config_path: &Path, id: u64) -> Result<()> {
    let config = auth::Config::load(&std::path::absolute(config_path)?)?;
    ensure!(!config.fixture, "repository initialization is not available in fixture mode");
    let (client, candidate, user) = config
        .clients
        .iter()
        .find_map(|client| {
            client
                .project
                .as_ref()
                .and_then(|p| p.candidates.iter().find(|c| c.id == id))
                .map(|c| (client, c, false))
                .or_else(|| {
                    client
                        .user
                        .as_ref()
                        .and_then(|p| p.candidates.iter().find(|c| c.id == id))
                        .map(|c| (client, c, true))
                })
        })
        .context("repository not listed in the authorized service configuration")?;
    github::GitHub::initialize(&config, client, candidate, user)?;
    println!("Verified memory branch: {}", candidate.repository);
    Ok(())
}

pub fn owner_setup(config_path: &Path, client_id: &str, user: bool) -> Result<()> {
    onboard::run(config_path, client_id, user)
}

pub fn serve(config_path: &Path) -> Result<()> {
    let path = std::path::absolute(config_path)?;
    let config = auth::Config::load(&path).context("read the remote MCP configuration")?;
    private_storage(&config.storage)?;
    let address = config.listen;
    let state = Arc::new(Server {
        config_path: path,
        initial: config,
        active: AtomicUsize::new(0),
        idle: idle::Idle::default(),
    });
    let app = Router::new()
        .route("/mcp", post(mcp).get(unsupported_get))
        .route("/replica", post(replica))
        .route("/.well-known/oauth-protected-resource/mcp", get(resource_metadata))
        .route("/.well-known/oauth-protected-resource", get(resource_metadata))
        .layer(DefaultBodyLimit::max(MAX_MESSAGE))
        .with_state(state);
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(3)
        .max_blocking_threads(MAX_ACTIVE)
        .enable_all()
        .build()?;
    rt.block_on(async move {
        let listener =
            tokio::net::TcpListener::bind(address).await.context("listen on the configured loopback address")?;
        axum::serve(listener, app).await.context("run remote MCP")
    })
}

fn private_storage(path: &Path) -> Result<()> {
    let metadata = fs::symlink_metadata(path).context("create the private service storage directory explicitly")?;
    ensure!(metadata.is_dir(), "service storage requires a real directory");
    #[cfg(unix)]
    ensure!(path.canonicalize()? == path, "service storage requires a canonical path");
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        ensure!(metadata.mode() & 0o077 == 0, "service storage must not be accessible to other users");
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        ensure!(metadata.file_attributes() & 0x400 == 0, "service storage must not be a reparse point");
    }
    Ok(())
}

fn load(server: &Server) -> Result<auth::Config> {
    let config = auth::Config::load(&server.config_path)?;
    ensure!(config.same_service(&server.initial), "service address, resource and storage require a restart");
    Ok(config)
}

fn reply(status: StatusCode, value: Option<Value>) -> Response {
    let mut r = match value {
        Some(v) => (status, [(header::CONTENT_TYPE, "application/json")], v.to_string()).into_response(),
        None => status.into_response(),
    };
    r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("private, no-store"));
    r.headers_mut().insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    r
}

fn challenge(config: &auth::Config) -> Response {
    let mut r = reply(StatusCode::UNAUTHORIZED, None);
    let auth = config
        .oauth_metadata_url()
        .map_or_else(|| "Bearer".to_string(), |uri| format!("Bearer resource_metadata=\"{uri}\", scope=\"memory\""));
    if let Ok(value) = HeaderValue::from_str(&auth) {
        r.headers_mut().insert(header::WWW_AUTHENTICATE, value);
    }
    r
}

async fn resource_metadata(State(server): State<Arc<Server>>, headers: HeaderMap) -> Response {
    let Ok(config) = load(&server) else { return reply(StatusCode::SERVICE_UNAVAILABLE, None) };
    if !config.allows_origin(&headers) {
        return reply(StatusCode::FORBIDDEN, None);
    }
    match config.oauth {
        Some(oauth) => reply(
            StatusCode::OK,
            Some(json!({"resource":config.resource,"authorization_servers":[oauth.issuer],
            "scopes_supported":["memory"],"bearer_methods_supported":["header"],"resource_name":"Paragma"})),
        ),
        None => reply(StatusCode::NOT_FOUND, None),
    }
}

async fn unsupported_get(State(server): State<Arc<Server>>, headers: HeaderMap) -> Response {
    let Ok(config) = load(&server) else { return reply(StatusCode::SERVICE_UNAVAILABLE, None) };
    if !config.allows_origin(&headers) {
        return reply(StatusCode::FORBIDDEN, None);
    }
    let mut r = reply(StatusCode::METHOD_NOT_ALLOWED, None);
    r.headers_mut().insert(header::ALLOW, HeaderValue::from_static("POST"));
    r
}

async fn mcp(State(server): State<Arc<Server>>, headers: HeaderMap, body: Bytes) -> Response {
    process(server, headers, body, false).await
}

async fn replica(State(server): State<Arc<Server>>, headers: HeaderMap, body: Bytes) -> Response {
    process(server, headers, body, true).await
}

async fn process(server: Arc<Server>, headers: HeaderMap, body: Bytes, is_replica: bool) -> Response {
    if server.active.try_update(Ordering::Acquire, Ordering::Relaxed, |n| (n < MAX_ACTIVE).then_some(n + 1)).is_err() {
        let mut r = reply(StatusCode::TOO_MANY_REQUESTS, None);
        r.headers_mut().insert(header::RETRY_AFTER, HeaderValue::from_static("2"));
        return r;
    }
    let guard = InFlight(server);
    tokio::task::spawn_blocking(move || dispatch(guard, &headers, &body, is_replica))
        .await
        .unwrap_or_else(|_| reply(StatusCode::SERVICE_UNAVAILABLE, None))
}

fn header_one<'a>(headers: &'a HeaderMap, name: &str) -> std::result::Result<Option<&'a str>, ()> {
    let mut fields = headers.get_all(name).iter();
    match (fields.next(), fields.next()) {
        (None, None) => Ok(None),
        (Some(value), None) => value.to_str().map(Some).map_err(|_| ()),
        _ => Err(()),
    }
}

fn version<'a>(headers: &'a HeaderMap, msg: &'a Value) -> std::result::Result<&'a str, (i64, &'static str)> {
    let bad = (-32020, "Request headers do not match the MCP message");
    let header = header_one(headers, "mcp-protocol-version").map_err(|_| bad)?;
    let method = msg["method"].as_str().unwrap_or_default();
    let body = msg["params"]["_meta"][VERSION_KEY].as_str();
    if method == "initialize" && header.is_none() && body.is_none() {
        return Ok(msg["params"]["protocolVersion"]
            .as_str()
            .filter(|v| rpc::LEGACY.contains(v))
            .unwrap_or(rpc::LEGACY[0]));
    }
    if body.is_some() || header == Some(rpc::CURRENT) {
        let Some(requested) = header else { return Err(bad) };
        if body != Some(requested) {
            return Err(bad);
        }
        if requested != rpc::CURRENT {
            return Err((-32022, "Unsupported protocol version"));
        }
        if msg.get("id").is_some() {
            if header_one(headers, "mcp-method").map_err(|_| bad)? != Some(method) {
                return Err(bad);
            }
            if matches!(method, "tools/call" | "resources/read" | "prompts/get") {
                let field = if method == "resources/read" { "uri" } else { "name" };
                let expected = msg["params"][field].as_str().ok_or(bad)?;
                let found = header_one(headers, "mcp-name").map_err(|_| bad)?;
                // All names this service advertises are literal ASCII. It
                // does not offer resources, prompts, or mirrored parameters.
                if found != Some(expected) {
                    return Err(bad);
                }
            }
        }
        return Ok(rpc::CURRENT);
    }
    let header = header.unwrap_or("2025-03-26");
    if rpc::LEGACY.contains(&header) { Ok(header) } else { Err((-32022, "Unsupported protocol version")) }
}

fn dispatch(guard: InFlight, headers: &HeaderMap, body: &[u8], is_replica: bool) -> Response {
    let Ok(config) = load(&guard.0) else { return reply(StatusCode::SERVICE_UNAVAILABLE, None) };
    if !config.allows_origin(headers) {
        return reply(StatusCode::FORBIDDEN, None);
    }
    let who = match config.authenticate(headers) {
        Ok(Some(who)) => who,
        Ok(None) => return challenge(&config),
        Err(_) => return reply(StatusCode::SERVICE_UNAVAILABLE, None),
    };
    if !is_replica && who.device && !config.fixture {
        return challenge(&config);
    }
    if header_one(headers, "content-type")
        .ok()
        .flatten()
        .and_then(|v| v.split(';').next())
        .is_none_or(|v| !v.trim().eq_ignore_ascii_case("application/json"))
    {
        return reply(StatusCode::UNSUPPORTED_MEDIA_TYPE, None);
    }
    let Ok(msg) = serde_json::from_slice::<Value>(body) else {
        return reply(
            StatusCode::BAD_REQUEST,
            Some(rpc::error(Value::Null, -32700, "Expected one UTF-8 JSON message")),
        );
    };
    if is_replica {
        return match rpc::replica(&config, &guard.0.idle, &who, msg) {
            Ok(v) => reply(StatusCode::OK, Some(v)),
            Err(e) if idle::retry_delay(&e).is_some() => {
                let wait = idle::retry_delay(&e).expect("reply has a retry delay");
                let seconds = (wait.as_secs() + u64::from(wait.subsec_nanos() != 0)).clamp(1, 86_400);
                let mut response = reply(StatusCode::TOO_MANY_REQUESTS, Some(json!({"status":"unavailable"})));
                response.headers_mut().insert(header::RETRY_AFTER, HeaderValue::from(seconds as u32));
                response
            }
            Err(_) => reply(StatusCode::FORBIDDEN, Some(json!({"status":"unavailable"}))),
        };
    }
    let accept_json = headers
        .get_all(header::ACCEPT)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .any(|v| v.split(';').next().is_some_and(|v| matches!(v.trim(), "application/json" | "*/*")));
    if !accept_json {
        return reply(StatusCode::NOT_ACCEPTABLE, None);
    }
    let id = msg.get("id").cloned().unwrap_or(Value::Null);
    if msg["jsonrpc"] != "2.0"
        || !msg["method"].is_string()
        || (!id.is_null() && !id.is_string() && !id.is_i64() && !id.is_u64())
    {
        return reply(StatusCode::BAD_REQUEST, Some(rpc::error(Value::Null, -32600, "Invalid JSON-RPC message")));
    }
    let ver = match version(headers, &msg) {
        Ok(ver) => ver,
        Err((code, text)) => {
            let mut err = rpc::error(id, code, text);
            if code == -32022 {
                err["error"]["data"] = json!({"supported":[rpc::CURRENT,"2025-11-25","2025-06-18","2025-03-26"]});
            }
            return reply(StatusCode::BAD_REQUEST, Some(err));
        }
    };
    match rpc::handle(&config, &guard.0.idle, &who, &msg, ver) {
        Some(value) => {
            let status = if ver == rpc::CURRENT && value["error"]["code"].as_i64() == Some(-32601) {
                StatusCode::NOT_FOUND
            } else {
                StatusCode::OK
            };
            reply(status, Some(value))
        }
        None => reply(StatusCode::ACCEPTED, None),
    }
}
