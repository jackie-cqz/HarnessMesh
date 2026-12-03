//! A persisted scheduling fence and its loopback-only owner controls.
use super::*;
use axum::{extract::Request, http::Method};
use std::{path::PathBuf, sync::OnceLock};
use tokio::sync::{RwLock as AsyncRwLock, RwLockReadGuard};

pub const FEATURE: &str = "node-maintenance-v1";
// Unstripped developer builds can exceed the limit used for release bundles.
pub const EXECUTABLE_HASH_LIMIT: u64 = 1024 * 1024 * 1024;
const BLOCKED: &str = "node is in maintenance; review its state before resuming execution";
type Fence = Arc<AsyncRwLock<Option<NodeMaintenance>>>;

#[derive(Clone, Debug, Serialize)]
pub struct Build {
    pub executable: PathBuf,
    pub sha256: String,
}

pub fn running_build() -> anyhow::Result<&'static Build> {
    static BUILD: OnceLock<std::result::Result<Build, String>> = OnceLock::new();
    BUILD
        .get_or_init(|| {
            (|| {
                let executable = std::env::current_exe()?;
                #[cfg(target_os = "linux")]
                let loaded = FilePath::new("/proc/self/exe");
                #[cfg(not(target_os = "linux"))]
                let loaded = &executable;
                let sha256 = hmesh_security::file_sha256(loaded, EXECUTABLE_HASH_LIMIT)?;
                anyhow::Ok(Build { executable, sha256 })
            })()
            .map_err(|error| format!("cannot identify the running build: {error}"))
        })
        .as_ref()
        .map_err(|error| anyhow::anyhow!("{error}"))
}

pub fn verify_pinned_build(config: &NodeConfig) -> anyhow::Result<()> {
    if let Some(expected) = config
        .maintenance
        .as_ref()
        .and_then(|record| record.build_sha256.as_deref())
    {
        anyhow::ensure!(
            running_build()?.sha256 == expected,
            "this Daemon does not match the build selected for this node"
        );
    }
    Ok(())
}

/// Uses a field unknown to legacy binaries so they fail closed while loading
/// node.toml. Retain the field after resuming to fence stale launchers.
pub fn write_fence(dir: &FilePath, record: &NodeMaintenance) -> anyhow::Result<()> {
    let path = dir.join("node.toml");
    let mut document: toml::Value = toml::from_str(&fs::read_to_string(&path)?)?;
    document
        .as_table_mut()
        .context("node configuration must be a TOML table")?
        .insert("maintenance".into(), toml::Value::try_from(record)?);
    let config: NodeConfig = document.clone().try_into()?;
    config.validate()?;
    atomic_write(&path, toml::to_string_pretty(&document)?.as_bytes())
}

pub(crate) fn new(config: &NodeConfig) -> Fence {
    Arc::new(AsyncRwLock::new(config.maintenance.clone()))
}

pub(crate) fn paused(record: &Option<NodeMaintenance>) -> bool {
    record.as_ref().is_some_and(|record| record.paused)
}

pub(crate) fn blocked() -> MeshError {
    MeshError::new(ErrorCode::TaskConflict, BLOCKED)
}

/// Tracked work acquired before the fence can finish. The read guard must
/// remain held until the current admission or workspace reservation commits.
pub(crate) async fn dispatch(s: &AppState) -> Option<RwLockReadGuard<'_, Option<NodeMaintenance>>> {
    let fence = s.maintenance.read().await;
    (!paused(&fence)).then_some(fence)
}

pub(crate) async fn gate(
    State(fence): State<Fence>,
    request: Request,
    next: middleware::Next,
) -> Response {
    let path = request.uri().path();
    let controls = matches!(
        path,
        "/local/maintenance/begin"
            | "/local/maintenance/resume"
            | "/local/stop"
            | "/hmesh/v1/native/control"
    );
    // GET routes that perform admission-like dynamic work are explicitly
    // gated below. Ordinary receipt, progress and status queries remain open.
    let dynamic_read = path.starts_with("/local/")
        && (path.ends_with("/history") || path == "/local/history/folder");
    let read_only = matches!(*request.method(), Method::GET | Method::HEAD) && !dynamic_read;
    let drains_work = request.method() == Method::POST
        && (path.ends_with("/cancel") || path.ends_with("/reject") || path.ends_with("/release"));
    if controls || read_only || drains_work {
        return next.run(request).await;
    }
    let fence = fence.read().await;
    if paused(&fence) {
        return ApiError(blocked()).into_response();
    }
    next.run(request).await
}

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/local/maintenance", get(status))
        .route("/local/maintenance/begin", post(begin))
        .route("/local/maintenance/resume", post(resume))
}

#[derive(Serialize)]
struct Drain {
    running_tasks: usize,
    active_sessions: usize,
    workspace_reviews: usize,
    integration_active: bool,
}

impl Drain {
    fn ready(&self) -> bool {
        self.running_tasks == 0
            && self.active_sessions == 0
            && self.workspace_reviews == 0
            && !self.integration_active
    }
}

fn drain(s: &AppState) -> hmesh_core::Result<Drain> {
    let running_tasks = s.store.active_task_count()?;
    Ok(Drain {
        running_tasks,
        active_sessions: s.store.sessions_in_flight()?.len(),
        workspace_reviews: s
            .store
            .workspace_leases()?
            .iter()
            .filter(|lease| lease.needs_review)
            .count()
            + s.store
                .session_workspace_leases()?
                .iter()
                .filter(|lease| lease.needs_review)
                .count(),
        integration_active: s.integration_slots.available_permits() == 0,
    })
}

fn build() -> hmesh_core::Result<&'static Build> {
    running_build().map_err(|error| internal(error).0)
}

fn view(s: &AppState, record: &Option<NodeMaintenance>) -> hmesh_core::Result<Value> {
    let drain = drain(s)?;
    let phase = match (paused(record), drain.ready()) {
        (false, _) => "open",
        (true, false) => "draining",
        (true, true) => "frozen",
    };
    Ok(json!({
        "phase": phase,
        "ready_to_stop": phase == "frozen",
        "node_id": s.instance.card.node_id,
        "pid": std::process::id(),
        "database_schema": hmesh_store::SCHEMA_VERSION,
        "build": build()?,
        "maintenance": record,
        "drain": drain,
    }))
}

async fn status(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    headers: HeaderMap,
) -> ApiResult<Value> {
    s.owner(&headers, &c)?;
    let fence = s.maintenance.read().await;
    Ok(Json(view(&s, &fence)?))
}

async fn begin(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    headers: HeaderMap,
) -> ApiResult<Value> {
    s.owner(&headers, &c)?;
    let mut fence = s.maintenance.write().await;
    if *s.shutdown.borrow() {
        return Err(blocked().into());
    }
    if !paused(&fence) {
        let record = NodeMaintenance {
            maintenance_id: Uuid::new_v4(),
            started_at: now(),
            paused: true,
            build_sha256: Some(build()?.sha256.clone()),
        };
        write_fence(&s.instance.dir, &record).map_err(internal)?;
        *fence = Some(record);
    }
    Ok(Json(view(&s, &fence)?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Resume {
    maintenance_id: Uuid,
    build_sha256: String,
}

async fn resume(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    headers: HeaderMap,
    Json(request): Json<Resume>,
) -> ApiResult<Value> {
    s.owner(&headers, &c)?;
    let mut fence = s.maintenance.write().await;
    let Some(current) = fence.as_ref() else {
        return Err(MeshError::input("no maintenance fence is present").into());
    };
    if *s.shutdown.borrow()
        || current.maintenance_id != request.maintenance_id
        || current.build_sha256.as_deref() != Some(request.build_sha256.as_str())
        || build()?.sha256 != request.build_sha256
    {
        return Err(MeshError::new(
            ErrorCode::TaskConflict,
            "maintenance ID or selected/running build changed; review maintenance status",
        )
        .into());
    }
    if current.paused {
        if !drain(&s)?.ready() {
            return Err(MeshError::new(
                ErrorCode::TaskConflict,
                "work is still draining or workspace exit is unconfirmed",
            )
            .into());
        }
        let mut record = current.clone();
        record.paused = false;
        write_fence(&s.instance.dir, &record).map_err(internal)?;
        *fence = Some(record);
    }
    Ok(Json(view(&s, &fence)?))
}

pub(crate) async fn stop(s: &AppState) -> hmesh_core::Result<()> {
    let fence = s.maintenance.clone().write_owned().await;
    if paused(&fence) && !drain(s)?.ready() {
        return Err(MeshError::new(
            ErrorCode::TaskConflict,
            "maintenance is still draining; inspect or cancel the original work",
        ));
    }
    let shutdown = s.shutdown.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        let _ = shutdown.send(true);
        drop(fence);
    });
    Ok(())
}
