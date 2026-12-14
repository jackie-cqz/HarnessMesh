//! Read a single client's configuration and query the directory with that
//! profile's credential. No startup, configuration writes or model probes.
use super::*;
use hmesh_core::agent_inventory::McpState;
use hmesh_core::native_delegation::NativeProfile;

pub(super) async fn profile(
    dir: &std::path::Path,
    owner: &hmesh_transport::Client,
    harness: HarnessKind,
) -> Result<(NativeProfile, hmesh_transport::Client)> {
    let rows: Vec<Value> = owner.get("/local/native/profiles").await?;
    let p = selected(&rows, harness).context("no active primary profile for this client")?;
    let client = hmesh_mcp::profile_client(dir, p.profile_id, p.installation)?;
    Ok((p, client))
}
fn selected(rows: &[Value], harness: HarnessKind) -> Option<NativeProfile> {
    let mut matches = rows.iter().filter(|v| {
        v["harness"] == harness.as_str() && v["selected"] == true && v["detached"] != true
    });
    let p = matches.next()?;
    if matches.next().is_some() {
        return None;
    }
    serde_json::from_value(p.clone()).ok()
}
pub(super) fn kind(name: &str) -> Result<HarnessKind> {
    serde_json::from_value(json!(name)).context("unknown client; see hmesh agent catalog")
}

pub(super) async fn run(instance: &Instance, name: &str) -> Result<Value> {
    let harness = kind(name)?;
    let mut checks = Vec::new();
    let mut check = |code: &str, state: &str, hint: &str| {
        checks.push(json!({"code":code,"state":state,"hint":hint}))
    };
    let mut report =
        json!({"diagnostic":"caller","harness":harness,"cli_schema":hmesh_store::SCHEMA_VERSION});
    let inspect = async {
        let owner = local_client(instance).ok()?;
        let daemon: Value = owner.get("/local/status").await.ok()?;
        report["daemon_schema"] = daemon["schema_version"].clone();
        report["daemon_version"] = daemon["daemon_version"].clone();
        check("daemon", "ok", "Daemon 可达");
        if daemon["schema_version"] != hmesh_store::SCHEMA_VERSION {
            check(
                "schema",
                "blocked",
                "数据版本不一致，请用同版 CLI 与 Daemon 核对 maintenance status",
            );
        }
        let digest = hmesh_daemon::maintenance::running_build()
            .ok()
            .map(|b| b.sha256.as_str());
        if digest.is_some() && digest != daemon["build_sha256"].as_str() {
            check(
                "cli_build",
                "warning",
                "CLI 和 Daemon 构建不同，请核对运行路径及维护版本",
            );
        }
        let Ok(rows) = owner.get::<Vec<Value>>("/local/native/profiles").await else {
            check(
                "profiles",
                "blocked",
                "无法读取配置档，请核对 Daemon 版本和本地权限",
            );
            return Some(());
        };
        let Some(p) = selected(&rows, harness) else {
            check(
                "profile",
                "blocked",
                "没有唯一有效的主配置档，请检查 hmesh native profiles 和 agent connect-mcp",
            );
            return Some(());
        };
        let row = rows
            .iter()
            .find(|r| r["profile_id"] == json!(p.profile_id))?;
        let (binding, id, installation, exe) =
            hmesh_runtime::agent_inventory::diagnostic_binding(&instance.dir, harness);
        report["configuration"] = json!(binding);
        match binding {
            McpState::Manual => check(
                "binding",
                "warning",
                "手动接入，请在客户端核对 MCP 节点和配置档",
            ),
            McpState::Configured if id == Some(p.profile_id) && installation == p.installation => {
                check("binding", "ok", "MCP 配置指向本机当前身份");
                let configured = exe.filter(|path| path.is_file()).and_then(|path| {
                    hmesh_security::file_sha256(
                        &path,
                        hmesh_daemon::maintenance::EXECUTABLE_HASH_LIMIT,
                    )
                    .ok()
                });
                match (configured, daemon["build_sha256"].as_str()) {
                    (Some(sha), Some(running)) if sha == running => {
                        check("configured_build", "ok", "配置中的 MCP 与 Daemon 构建一致")
                    }
                    (Some(_), Some(_)) => check(
                        "configured_build",
                        "warning",
                        "配置中的 MCP 与 Daemon 构建不同，请核对启动路径并重载 MCP",
                    ),
                    _ => check(
                        "configured_build",
                        "warning",
                        "无法确认配置中的 MCP 构建，请核对启动路径",
                    ),
                }
            }
            McpState::OtherNode => {
                check("binding", "blocked", "MCP 指向其他节点，请核对当前数据目录")
            }
            McpState::Disabled => check(
                "binding",
                "blocked",
                "客户端已禁用 MCP，请在客户端启用后重载",
            ),
            McpState::NotConfigured => check(
                "binding",
                "blocked",
                "没有找到 MCP 配置，请检查 hmesh agent connect-mcp",
            ),
            McpState::Unresolved => check(
                "binding",
                "blocked",
                "MCP 配置无法识别或程序不存在，请检查启动命令",
            ),
            McpState::Configured => check(
                "binding",
                "blocked",
                "MCP 身份不匹配，请用 hmesh agent connect-mcp 检查配置并重载客户端",
            ),
        }
        report["connection"] = row["connection_state"].clone();
        report["scope"] = row["scope"].clone();
        if row["connection_state"] == "online" {
            check("connection", "ok", "MCP 有在线连接");
            match row["mcp_build"].as_str() {
                Some("match") => check("mcp_build", "ok", "在线 MCP 与 Daemon 构建一致"),
                Some("different") => check(
                    "mcp_build",
                    "warning",
                    "存在不同构建的 MCP，请检查客户端启动路径并重载 MCP",
                ),
                _ => check(
                    "mcp_build",
                    "warning",
                    "部分连接没有报告构建信息，请核对旧客户端并重载 MCP",
                ),
            }
        } else {
            check(
                "connection",
                "blocked",
                "没有在线连接，请在原生客户端启用或重载 HarnessMesh MCP",
            )
        }
        match row["scope"].as_str() {
            Some("denied") => check(
                "scope",
                "blocked",
                &format!(
                    "未授权发起委派。由本机用户按需执行 hmesh native scope {} local 或选择 cross-computer",
                    p.profile_id
                ),
            ),
            Some("local") => check("scope", "ok", "仅允许本机委派，跨电脑需单独授权"),
            Some("cross_computer") => check("scope", "ok", "允许跨电脑委派，执行端仍需授权"),
            _ => check("scope", "blocked", "未知委派权限，请核对版本"),
        }
        let Ok(client) = hmesh_mcp::profile_client(&instance.dir, p.profile_id, p.installation)
        else {
            check("credential", "blocked", "配置档凭据不可用，请核对接入状态");
            return Some(());
        };
        let Ok(nodes) = client
            .get::<Vec<MeshNode>>("/local/mesh/agents?scoped_projects=true")
            .await
        else {
            check(
                "directory",
                "blocked",
                "无法用该身份查询目录，请检查 MCP 凭据和 Daemon 版本",
            );
            return Some(());
        };
        let ready = nodes
            .iter()
            .filter(|n| n.reachable && p.scope.permits(!n.local))
            .flat_map(|n| &n.agents)
            .filter(|a| {
                !a.project_ids.is_empty()
                    && a.availability == "idle"
                    && a.probe.managed_run == "passed"
            })
            .count();
        report["visible_idle_agents"] = json!(ready);
        report["unreachable_nodes"] = json!(nodes.iter().filter(|n| !n.reachable).count());
        if ready == 0 {
            check(
                "directory",
                "warning",
                "该身份没有空闲且已验证的目标，请检查设备发现、接单授权和项目目录",
            )
        } else {
            check("directory", "ok", "已发现空闲执行端，具体任务仍需预检")
        }
        Some(())
    };
    if inspect.await.is_none() {
        check(
            "daemon",
            "blocked",
            "Daemon 不可达，请核对节点目录和 hmesh daemon status",
        )
    }
    report["ok"] = json!(!checks.iter().any(|v| v["state"] == "blocked"));
    report["checks"] = json!(checks);
    Ok(report)
}
