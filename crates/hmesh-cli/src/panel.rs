//! Read-only loopback monitor. No daemon lifecycle or management routes.
mod monitor;
mod preferences;
use axum::{
    Json,
    extract::{DefaultBodyLimit, Path, Request, State},
    http::{HeaderValue, Method, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::get,
};
use hmesh_security::Instance;
use hmesh_transport::Client;
use serde_json::{Value, json};
use std::{
    net::Ipv4Addr,
    path::{Path as FilePath, PathBuf},
    sync::Arc,
    time::Duration,
};
use subtle::ConstantTimeEq;
use tokio::{net::TcpListener, sync::Semaphore};
use uuid::Uuid;

#[derive(Clone)]
struct Panel {
    client: Client,
    data_dir: PathBuf,
    host: String,
    origin: String,
    token: String,
    requests: Arc<Semaphore>,
}

pub async fn run(dir: &FilePath, port: u16, json_output: bool) -> anyhow::Result<()> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await?;
    let instance = Instance::load(dir)?;
    let client = hmesh_daemon::local_client(&instance)?;
    tokio::time::timeout(Duration::from_secs(3), client.get::<Value>("/local/status"))
        .await
        .map_err(|_| anyhow::anyhow!("Daemon did not respond; check daemon status"))??;
    let host = format!("127.0.0.1:{}", listener.local_addr()?.port());
    let token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    let origin = format!("http://{host}");
    let url = format!("{origin}/#access={token}");
    let state = Panel {
        client,
        data_dir: instance.dir,
        host,
        origin,
        token,
        requests: Arc::new(Semaphore::new(32)),
    };
    let app = monitor::routes()
        .merge(preferences::common())
        .route(
            "/assets/panel.css",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
                    include_str!("../../../web/panel/panel.css"),
                )
            }),
        )
        .route(
            "/assets/brand.svg",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "image/svg+xml")],
                    include_str!("../../../web/panel/brand.svg"),
                )
            }),
        )
        .route("/assets/agent-icons/{name}", get(agent_icon))
        .route(
            "/favicon.ico",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "image/x-icon")],
                    include_bytes!("../../../web/panel/favicon.ico").as_slice(),
                )
            }),
        )
        .route(
            "/assets/theme.js",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
                    include_str!("../../../web/panel/theme.js"),
                )
            }),
        )
        .route(
            "/assets/progress.css",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
                    include_str!("../../../web/panel/progress.css"),
                )
            }),
        )
        .fallback(|| async { error(StatusCode::NOT_FOUND, "NOT_FOUND") })
        .layer(DefaultBodyLimit::max(524288))
        .layer(middleware::from_fn_with_state(state.clone(), guard))
        .with_state(state);

    if json_output {
        println!(
            "{}",
            json!({"url":url,"pid":std::process::id(),"owned_daemon_pid":null,"scope":"loopback-monitor"})
        );
    } else {
        println!(
            "HarnessMesh · Read-only monitor\n{url}\nKeep this local link private. Ctrl+C closes only the monitor."
        );
    }
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await?;
    Ok(())
}
async fn shutdown_signal() {
    #[cfg(unix)]
    {
        if let Ok(mut term) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            tokio::select! {_=ctrl_c_signal()=>{},_=term.recv()=>{}};
            return;
        }
    }
    ctrl_c_signal().await;
}
async fn ctrl_c_signal() {
    // A missing console/signal handler is not a shutdown request.
    if tokio::signal::ctrl_c().await.is_err() {
        std::future::pending::<()>().await;
    }
}
fn error(status: StatusCode, code: &str) -> Response {
    (status, Json(json!({"error":{"code":code}}))).into_response()
}
async fn guard(State(s): State<Panel>, req: Request, next: Next) -> Response {
    let permit = s.requests.clone().try_acquire_owned();
    let mut response = if permit.is_err() {
        error(StatusCode::TOO_MANY_REQUESTS, "PANEL_BUSY")
    } else if req
        .headers()
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        != Some(s.host.as_str())
    {
        error(StatusCode::FORBIDDEN, "INVALID_HOST")
    } else if req
        .headers()
        .get(header::ORIGIN)
        .is_some_and(|h| h.as_bytes() != s.origin.as_bytes())
        || req
            .headers()
            .get("sec-fetch-site")
            .is_some_and(|h| h == "cross-site")
    {
        error(StatusCode::FORBIDDEN, "CROSS_ORIGIN_DENIED")
    } else if req.uri().path().starts_with("/api/") {
        let token = req
            .headers()
            .get(header::AUTHORIZATION)
            .and_then(|h| h.to_str().ok())
            .and_then(|h| h.strip_prefix("Bearer "))
            .unwrap_or("");
        if !bool::from(token.as_bytes().ct_eq(s.token.as_bytes())) {
            error(StatusCode::UNAUTHORIZED, "PANEL_ACCESS_REQUIRED")
        } else if req.method() != Method::GET {
            error(StatusCode::FORBIDDEN, "MONITOR_READ_ONLY")
        } else {
            next.run(req).await
        }
    } else {
        next.run(req).await
    };
    if response.status().is_client_error()
        && !response
            .headers()
            .get(header::CONTENT_TYPE)
            .is_some_and(|h| h.to_str().is_ok_and(|s| s.starts_with("application/json")))
    {
        response = error(response.status(), "INVALID_REQUEST");
    }
    let headers = response.headers_mut();
    for (name, value) in [
        ("cache-control", "no-store"),
        ("referrer-policy", "no-referrer"),
        ("x-content-type-options", "nosniff"),
        ("x-frame-options", "DENY"),
        (
            "content-security-policy",
            "default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; img-src 'self' data:; base-uri 'none'; frame-ancestors 'none'; form-action 'none'",
        ),
    ] {
        headers.insert(name, HeaderValue::from_static(value));
    }
    response
}

async fn agent_icon(Path(name): Path<String>) -> Response {
    macro_rules! artwork {
        ($file:literal) => {
            include_bytes!(concat!("../../../web/panel/agent-icons/", $file))
        };
    }
    let bytes: &'static [u8] = match name.as_str() {
        "pi.svg" => artwork!("pi.svg"),
        "opencode.svg" => artwork!("opencode.svg"),
        "opencode-dark.svg" => artwork!("opencode-dark.svg"),
        "dsh.svg" => artwork!("dsh.svg"),
        "codex.png" => artwork!("codex.png"),
        "codex-dark.png" => artwork!("codex-dark.png"),
        "claude-code.png" => artwork!("claude-code.png"),
        "hermes.png" => artwork!("hermes.png"),
        "kimi.png" => artwork!("kimi.png"),
        "minimax.png" => artwork!("minimax.png"),
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    let mime = if name.ends_with(".svg") {
        "image/svg+xml"
    } else {
        "image/png"
    };
    ([(header::CONTENT_TYPE, mime)], bytes).into_response()
}
