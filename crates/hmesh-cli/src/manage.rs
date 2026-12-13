//! Local owner operations. Use the same validated daemon endpoints as other clients.
use anyhow::{Context, Result, ensure};
use clap::Subcommand;
use hmesh_core::recent_requests::{RecentRequestsQuery, RequestKind};
use hmesh_transport::Client;
use serde_json::{Value, json};
use std::{fs, path::PathBuf};
use uuid::Uuid;

#[derive(Subcommand)]
pub(super) enum Project {
    List,
    /// Register folders. Use --pick for a system folder dialog.
    Add {
        #[arg(required_unless_present = "pick", conflicts_with = "pick")]
        paths: Vec<PathBuf>,
        #[arg(long)]
        pick: bool,
        #[arg(long)]
        name: Option<String>,
    },
    Rename {
        id: String,
        name: String,
    },
    Hide {
        id: String,
    },
    Restore {
        id: String,
    },
    /// Remove only the registration, never the directory.
    Remove {
        id: String,
    },
    /// Update one project's pin, ordering or sharing preferences.
    Update {
        id: String,
        #[arg(long)]
        pinned: Option<bool>,
        #[arg(long)]
        shared: Option<bool>,
        #[arg(long, allow_hyphen_values = true)]
        move_by: Option<i64>,
    },
    /// Discover folders with native history or inspect a folder before registration.
    Folders {
        path: Option<PathBuf>,
        #[arg(long)]
        refresh: bool,
    },
    /// Ask registered clients about existing sessions in this project.
    History {
        id: String,
        #[arg(long)]
        refresh: bool,
    },
}

pub(super) async fn project(client: &Client, cmd: Project) -> Result<Value> {
    use Project::*;
    let (id, suffix, body) = match cmd {
        List => return Ok(client.get("/local/projects").await?),
        Add { paths, pick, name } => {
            let paths = if pick {
                crate::folder_picker::pick(None, true)
                    .await
                    .map_err(|e| anyhow::anyhow!("folder picker: {e:?}"))?
            } else {
                paths
            };
            ensure!(
                name.is_none() || paths.len() <= 1,
                "--name requires a single folder"
            );
            let mut roots = Vec::new();
            for path in paths {
                let root = fs::canonicalize(&path)
                    .with_context(|| format!("cannot open {}", path.display()))?;
                ensure!(root.is_dir(), "expected a directory");
                if !roots.contains(&root) {
                    roots.push(root)
                }
            }
            let mut added = Vec::<Value>::new();
            for path in roots {
                added.push(
                    client
                        .post("/local/projects", &json!({"path":path,"name":name}))
                        .await
                        .with_context(|| {
                            format!(
                                "registering {} ({} earlier folders registered)",
                                path.display(),
                                added.len()
                            )
                        })?,
                );
            }
            return Ok(json!({"projects":added}));
        }
        Rename { id, name } => (id, "", json!({"name":name})),
        Hide { id } => (id, "", json!({"hidden":true})),
        Restore { id } => (id, "", json!({"hidden":false})),
        Remove { id } => (id, "/remove", json!({})),
        Update {
            id,
            pinned,
            shared,
            move_by,
        } => {
            ensure!(
                pinned.is_some() || shared.is_some() || move_by.is_some(),
                "specify --pinned, --shared or --move-by"
            );
            (
                id,
                "",
                json!({"pinned":pinned,"shared":shared,"move_by":move_by}),
            )
        }
        Folders { path, refresh } => {
            let url = match path {
                Some(path) => {
                    let path = fs::canonicalize(path)?;
                    ensure!(path.is_dir(), "expected a directory");
                    let query = url::form_urlencoded::Serializer::new(String::new())
                        .append_pair("path", path.to_str().context("non-UTF8 path")?)
                        .finish();
                    format!("/local/history/folder?{query}&refresh={refresh}")
                }
                None => format!("/local/history?refresh={refresh}"),
            };
            return Ok(client.get_with_timeout(&url, 40).await?);
        }
        History { id, refresh } => {
            hmesh_core::projects::validate_project_id(&id)?;
            return Ok(client
                .get_with_timeout(
                    &format!("/local/projects/{id}/history?refresh={refresh}"),
                    40,
                )
                .await?);
        }
    };
    hmesh_core::projects::validate_project_id(&id)?;
    Ok(client
        .post(&format!("/local/projects/{id}{suffix}"), &body)
        .await?)
}

#[derive(Subcommand)]
pub(super) enum Agent {
    /// Inspect connected profiles, legacy MCP entries and receiver configuration.
    Status { harness: Option<String> },
    /// Initialize a configured MCP client locally without calling its model.
    VerifyMcp { profile: Uuid },
    /// Check ACP and register this receiver. Never enables it or invokes a model.
    Prepare {
        harness: String,
        #[arg(long)]
        project: String,
        #[arg(long)]
        profile: Option<Uuid>,
    },
    /// Preview or detach an ACP-only receiver by agent ID. Use integrations detach for products with profiles.
    Detach {
        agent: Uuid,
        #[arg(long)]
        confirm: Option<String>,
    },
    /// Check the receiver's current Git checkout without modifying it.
    Git { agent: Uuid },
    /// Inspect or replace a receiver's workspace configuration.
    Workspace {
        agent: Uuid,
        #[arg(long,value_parser=["shared","git-worktree"])]
        mode: Option<String>,
        #[arg(long, requires = "mode")]
        git: Option<PathBuf>,
        #[arg(long, requires = "mode")]
        require: Vec<String>,
    },
}
fn harness_id(name: &str) -> Result<hmesh_core::HarnessKind> {
    serde_json::from_value(json!(name)).context("unknown ACP product")
}
pub(super) async fn agent(client: &Client, cmd: Agent) -> Result<Value> {
    use Agent::*;
    let result: Value = match cmd {
        Detach { agent, confirm } => {
            let path = format!("/local/native/profiles/{agent}/detach");
            let view: Value = client.get(&path).await?;
            ensure!(
                // After a partial detach the daemon has persisted a revoked
                // profile, even for a receiver that never had an MCP identity.
                view["standalone"] == true || view["cleanup"]["legacy_mcp"] == true,
                "use integrations detach for native profiles"
            );
            if let Some(confirm) = confirm {
                client.post(&path, &json!({"confirm":confirm})).await?
            } else {
                view
            }
        }
        VerifyMcp { profile } => {
            let url = format!("/local/native/profiles/{profile}/verify-mcp");
            client.post(&url, &json!({})).await?
        }
        Prepare {
            harness,
            project,
            profile,
        } => {
            let kind = harness_id(&harness)?;
            hmesh_core::projects::validate_project_id(&project)?;
            let url = format!("/local/agent-inventory/onboard/{kind}");
            let body = json!({"profile_id":profile,"project_id":project});
            client.post_with_timeout(&url, &body, 40).await?
        }
        Workspace {
            agent,
            mode: Some(mode),
            git,
            require,
        } => {
            let body = hmesh_core::projects::AgentWorkspace {
                workspace_mode: mode,
                git_executable: git,
                required_checkout_paths: require,
            };
            client
                .post(&format!("/local/agents/{agent}/workspace"), &body)
                .await?
        }
        Workspace { agent, .. } => {
            let receiver: Value = client
                .get(&format!("/local/native/receivers/{agent}"))
                .await?;
            receiver["workspace"].clone()
        }
        Git { agent } => client.get(&format!("/local/agents/{agent}/git")).await?,
        Status { harness } => agent_status(client, harness).await?,
    };
    Ok(result)
}

async fn agent_status(client: &Client, harness: Option<String>) -> Result<Value> {
    let (mut profiles, mut legacy, agents, notes) = tokio::try_join!(
        client.get::<Vec<Value>>("/local/native/profiles"),
        client.get::<Vec<String>>("/local/agent-inventory/legacy-mcp"),
        client.get::<Vec<Value>>("/hmesh/v1/agents"),
        client.get::<Vec<Value>>("/hmesh/v1/agents/kinds")
    )?;
    let detected = if let Some(name) = &harness {
        profiles.retain(|p| p["harness"] == *name);
        legacy.retain(|p| p == name);
        if let Ok(kind) = harness_id(name)
            && kind.spec().command.is_some()
        {
            client
                .get::<Value>(&format!("/local/agent-inventory/onboard/{kind}"))
                .await?
        } else {
            ensure!(
                harness_id(name).is_ok() || crate::integrations::known(name)?,
                "unknown agent product"
            );
            Value::Null
        }
    } else {
        client.get("/local/agent-inventory").await?
    };
    // ACP-only registrations have no MCP profile. Conversely a profile can
    // point at its own ID or an explicitly bound receiver with a different ID.
    let mut receivers = Vec::new();
    for card in agents {
        let id: Uuid = serde_json::from_value(card["agent_id"].clone())?;
        let kind = notes
            .iter()
            .find(|n| n["agent_id"] == card["agent_id"])
            .map_or(&card["harness"], |n| &n["kind"]);
        if harness.as_ref().is_some_and(|wanted| kind != wanted) {
            continue;
        }
        let mut state = match client
            .get::<Value>(&format!("/local/native/receivers/{id}"))
            .await
        {
            Ok(v) => v,
            Err(e) => json!({"unavailable":e.code}),
        };
        state["agent_id"] = json!(id);
        state["harness"] = kind.clone();
        state["availability"] = card["availability"].clone();
        state["probe"] = card["probe"].clone();
        receivers.push(state);
    }
    Ok(json!({"profiles":profiles,"receivers":receivers,"legacy_mcp":legacy,"inventory":detected}))
}

#[derive(Subcommand)]
pub(super) enum Session {
    /// Inspect the local managed-session permissions granted to one computer.
    Shares { peer: Uuid },
    /// Replace permissions on a managed session. Use native live share for plugin windows.
    Share {
        session: Uuid,
        #[arg(long)]
        peer: Uuid,
        #[arg(long)]
        read_history: bool,
        #[arg(long, requires = "use_context")]
        append: bool,
        #[arg(long, requires = "append")]
        use_context: bool,
        #[arg(long)]
        read_current_result: bool,
        #[arg(long)]
        read_usage: bool,
    },
    Unshare {
        session: Uuid,
        #[arg(long)]
        peer: Uuid,
    },
    /// Update this computer's own title, pin or visibility. Empty title restores the original.
    Mark {
        session: Uuid,
        #[arg(long)]
        title: Option<String>,
        #[arg(long)]
        pinned: Option<bool>,
        #[arg(long)]
        hidden: Option<bool>,
    },
    /// Take over a released history entry by its exact native ID.
    Adopt {
        #[arg(long)]
        project: String,
        #[arg(long)]
        agent: Uuid,
        #[arg(long)]
        native_id: String,
        #[arg(long, required = true)]
        released_by_owner: bool,
    },
    /// Close the managed writer before reopening the history in its original client.
    Handback { session: Uuid },
}
pub(super) async fn session(client: &Client, cmd: Session) -> Result<Value> {
    use Session::*;
    let (peer, body) = match cmd {
        Shares { peer } => {
            return Ok(client
                .get(&format!("/local/peers/{peer}/session-shares"))
                .await?);
        }
        Mark {
            session,
            title,
            pinned,
            hidden,
        } => {
            ensure!(
                title.is_some() || pinned.is_some() || hidden.is_some(),
                "specify --title, --pinned or --hidden"
            );
            let body = hmesh_core::projects::UpdateSessionMark {
                title,
                pinned,
                hidden,
            };
            return Ok(client
                .post(&format!("/local/sessions/{session}/mark"), &body)
                .await?);
        }
        Handback { session } => {
            return Ok(client
                .post(
                    &format!("/local/sessions/{session}/native-handback"),
                    &json!({}),
                )
                .await?);
        }
        Adopt {
            project,
            agent,
            native_id,
            released_by_owner,
        } => {
            hmesh_core::projects::validate_project_id(&project)?;
            let url = format!("/local/projects/{project}/adopt-native");
            let body = json!({
                "agent_id": agent, "agent_session_id": native_id,
                "released_by_owner": released_by_owner
            });
            return Ok(client.post_with_timeout(&url, &body, 40).await?);
        }
        Share {
            session,
            peer,
            read_history,
            append,
            use_context,
            read_current_result,
            read_usage,
        } => (
            peer,
            json!({
                "peer": peer, "session": session,
                "access": {"list": true, "read_history": read_history, "append": append},
                "use_context": use_context, "read_current_result": read_current_result,
                "read_usage": read_usage
            }),
        ),
        Unshare { session, peer } => (peer, json!({"peer":peer,"session":session,"access":{}})),
    };
    Ok(client
        .post(&format!("/local/peers/{peer}/session-shares"), &body)
        .await?)
}

fn request_kind(input: &str) -> Result<RequestKind, String> {
    match input {
        "task" => Ok(RequestKind::Task),
        "session" => Ok(RequestKind::Session),
        _ => Err("expected task or session".into()),
    }
}

#[derive(Subcommand)]
pub(super) enum Request {
    /// Search the original local reservations, even when a peer is offline.
    List {
        #[arg(long, value_parser=request_kind)]
        kind: Option<RequestKind>,
        #[arg(long)]
        node_id: Option<Uuid>,
        #[arg(long)]
        since: Option<i64>,
        #[arg(long)]
        cursor: Option<String>,
        #[arg(long)]
        limit: Option<usize>,
    },
    /// Read the original receipt. Returning content requires current read access.
    Show {
        id: Uuid,
        #[arg(long, value_parser=request_kind)]
        kind: Option<RequestKind>,
        #[arg(long)]
        include_result: bool,
    },
    /// Cancel this task or exact turn only. Requires --kind task or --kind session.
    Cancel {
        id: Uuid,
        #[arg(long, value_parser=request_kind)]
        kind: RequestKind,
    },
}

pub(super) async fn request(client: &Client, cmd: Request) -> Result<Value> {
    Ok(match cmd {
        Request::List {
            kind,
            node_id,
            since,
            cursor,
            limit,
        } => {
            let query = RecentRequestsQuery {
                kind,
                node_id,
                since,
                cursor,
                limit,
            };
            client.get(&query.local_path()?).await?
        }
        Request::Show {
            id,
            kind,
            include_result,
        } => {
            let request = hmesh_mcp::RequestRef {
                request_id: id,
                kind,
                include_result,
            };
            hmesh_mcp::request_receipt(client, request).await?
        }
        Request::Cancel { id, kind } => {
            let resource = match kind {
                RequestKind::Session => "session-requests",
                RequestKind::Task => "requests",
            };
            client
                .post(&format!("/local/{resource}/{id}/cancel"), &json!({}))
                .await?
        }
    })
}

#[derive(clap::Args)]
pub(super) struct IncomingTurn {
    session: Uuid,
    #[arg(long)]
    source_node_id: Uuid,
    #[arg(long)]
    request_id: Uuid,
}
#[derive(Subcommand)]
pub(super) enum Progress {
    /// Read a specific turn executed here.
    Receipt(IncomingTurn),
    /// Stop only the specified incoming turn.
    Cancel(IncomingTurn),
}
pub(super) async fn progress(client: &Client, cmd: Option<Progress>) -> Result<Value> {
    let Some(command) = cmd else {
        return Ok(client.get("/local/progress").await?);
    };
    let target = match &command {
        Progress::Receipt(t) | Progress::Cancel(t) => t,
    };
    let path = format!("/local/progress/sessions/{}", target.session);
    let request_id = target.request_id;
    let source_node_id = target.source_node_id;
    Ok(match command {
        Progress::Receipt(_) => {
            let url =
                format!("{path}/receipt?request_id={request_id}&source_node_id={source_node_id}");
            client.get(&url).await?
        }
        Progress::Cancel(_) => {
            let body = hmesh_core::progress::ProgressRequest {
                request_id,
                source_node_id,
            };
            client.post(&format!("{path}/cancel"), &body).await?
        }
    })
}
