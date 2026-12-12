<h1 align="center"><img src="web/panel/brand.svg" width="32" height="32" alt="" align="absmiddle"> HarnessMesh</h1>

<p align="center"><strong>English</strong> · <a href="README_CN.md">简体中文</a></p>

HarnessMesh lets coding agents delegate work across computers you own. From Pi on your laptop, you can ask DeepSeek Harness on a paired workstation to run a project's tests, then retrieve the result using the original request ID. The same workflow works between agents on one computer.

Use MCP or Pi’s `/mesh` command to reach a shared Pi or DeepSeek Harness window. The owner chooses the window and the source profile that can use it. Pi also supports a separately verified background worker. [ACP](https://agentclientprotocol.com) remains available for managed execution.

With a running daemon, `hmesh panel` opens the read-only monitor. Use `hmesh panel --admin` for the existing owner controls. The setup command below, `panel --start-daemon`, also opens owner controls. [Native sessions](docs/native-hosts.md) · [Integration packs](docs/integrations.md) · [Protocol and recovery](docs/live-delivery.md)

![HarnessMesh Agent onboarding showing the separate MCP and ACP setup steps](docs/images/native-profile-onboarding.png)

## What you can do

- **Delegate in an agent's native client.** Discover available agents and projects, start a new session, or continue a session you have permission to use.
- **Control access by computer.** Pair devices over a LAN or Tailscale. On the receiving computer, grant task and session access to a paired computer and choose whether its requests require local approval.
- **Track work and recover results.** See status, the latest authorized reply preview, measured usage, and the original task or session receipt. Use the same request ID when a connection drops.
- **Hand off changes for testing.** Check a Git commit before execution, deliver selected uncommitted changes to an isolated worktree, and retrieve verified artifacts from the original request.
- **Connect and disconnect an agent in one place.** MCP and ACP use one primary identity per supported product on each node. The panel shows the steps and status for each capability.

## Quick start

Prebuilt macOS arm64 and Windows x64 development packages are available from the [runtime package workflow](docs/runtime-packages.md). To build from source, use Rust 1.90 or newer.

```sh
git clone https://github.com/jackie-cqz/HarnessMesh.git
cd HarnessMesh
cargo build --release --locked -p hmesh-cli
./target/release/hmesh panel --start-daemon
```

On Windows, use `target\release\hmesh.exe`. Open the complete local URL printed in the terminal. A fresh node started this way uses loopback for a single-computer trial. Use `--data-dir <absolute-path>` to keep a trial in a separate data directory. The panel uses 127.0.0.1 and the launch link grants owner access to it. Keep that link private.

### Connect a sending agent

1. Open **Agent 接入 → 接入 Agent** and choose an installed product.
2. In **委派与授权 → 发起委派**, preview and confirm the MCP configuration. For products with manual MCP setup, use a local scoped profile and add HarnessMesh in that client.
3. Reload the native client so it connects. Once it has connected, select **仅本机** for local delegation or **允许跨电脑** for paired computers. New profiles start with delegation disabled.

The panel checks the selected product on demand. `hmesh agent inventory` shows cached results, and `hmesh agent scan` runs an explicit scan. A working MCP connection is sufficient for a sending agent. [MCP setup and commands](docs/mcp.md)

### Enable a receiving agent

1. Open **接收委派**, then choose a project directory. You can register several local folders and choose a default session directory. On macOS, hold **⌘** to select multiple folders in the native dialog.
2. Install the ACP adapter if the panel offers one, then run **检查 ACP 并登记**.
3. Run **验证运行** and click **确认开启接单** after it passes. Configuration checks and handshakes use no model. Execution verification and delegated work use the receiving agent's model and credentials.

Local agents can use enabled local receivers when their sending scope allows it. With a paired computer, enable that device's task and session access on the receiving computer. Previously saved sessions can be shared with explicit permissions. [Panel onboarding](docs/local-panel.md#接入本机-agent) · [Session sharing](docs/mcp.md#共享已有会话)

### Send the first request

Ask the sending agent in its native client to use the HarnessMesh MCP tools.

1. Call `mesh_list_agents` and use the target's returned `ref` and an available project.
2. Call `mesh_send` with `agent`, `project`, and `message`. The tool returns a request ID. For a session continuation, use the permitted `node_id` and `session_id` instead of an agent and project.
3. Call `mesh_wait` with the same `request_id`. If the receiver requires approval, approve it in **工作待办** on that computer. The original receipt is also available in **运行与进展**.

For structured tasks and Git input, use the [task and artifact tools](docs/mcp.md#结构化任务与回执).

## Supported agents

The MCP column describes how the product connects as a sender. The ACP column describes what runs on a receiving computer.

| Agent | ACP command | MCP setup |
|---|---|---|
| OpenCode | `opencode` (`opencode acp`) | Panel writes the native configuration |
| Claude Code | `claude-agent-acp` | Panel writes the native configuration |
| Codex | `codex-acp` | Panel writes the native configuration and adds completion reporting |
| Pi | `pi-acp` | Panel writes the current Pi configuration |
| DeepSeek Harness | `dsh` (`dsh --profile acp`) | Panel writes the Web profile's MCP patch |
| Hermes Agent | `hermes` (`hermes acp`) | Manual stdio MCP configuration |
| Kimi Code CLI | `kimi` (`kimi acp`) | Manual stdio MCP configuration |
| MiniMax Code | `mcode` (`mcode acp`) | Manual stdio MCP configuration |
| Other ACP agents | Command and arguments you provide | Depends on the client |

Pi, Codex, and Claude Code use separate ACP adapters in addition to the native client. The panel can install recommended adapters for those products and an execution runtime for DeepSeek Harness. The other named products expose ACP through their own CLI. DeepSeek Harness needs Node.js 24.9 or newer. Configure model settings in the native client, or use `hmesh agent service` for supported standalone execution settings. [Adapter installation and requirements](docs/local-panel.md#安装-acp-适配器) · [Manual MCP setup](docs/mcp.md#手动接入)

Switching the client configuration for a product requires confirmation and fresh grants. To disconnect an agent, open its **接入检查** tab and choose **解除接入**. HarnessMesh revokes the profile, removes managed MCP settings, and stops the receiving side. It cleans up ACP dependencies it owns when they are no longer used. Remove manually configured MCP entries in the native client. A retry runs the unfinished cleanup steps. Reconnecting the same product reuses its identity and requires a new connection and consent. The node owner can still inspect historical receipts.

## Connect two computers

Run `hmesh setup --full` on a computer that receives work. Use `--network direct` for an approved LAN or VPN, or `--network tailscale` for Tailnet connectivity. Use `hmesh setup --mcp-only` on a sending-only computer. That node can initiate pairing and delegation without accepting inbound connections.

### Pair the computers

1. Go to **电脑与授权 → 配对新电脑**. On a supported direct network you can select a nearby device and enter the one-time passcode shown on that device. You can also paste its pairing code and check the incoming approval.
2. On the receiver, open **管理授权** for the paired device and enable task and session access. This covers enabled receivers and their eligible project directories. Pairing and device authorization are separate steps.
3. Set the device's inbound approval policy. **工作待办** is where the receiving owner approves work in confirmation mode. Sharing existing session content, handing over patches, and retrieving restricted artifacts have their own controls.

HarnessMesh uses mutual TLS with pinned certificates between peers. For two computers that cannot connect directly, an optional self-hosted relay forwards encrypted traffic. Keep pairing and relay codes private. [LAN and Tailscale](docs/quickstart-tailnet.md) · [Relay setup](docs/cloud-server.md) · [Security](docs/security.md)

## Follow work in the panel

The read-only monitor groups active and waiting tasks by computer and project under **当前任务**. Expand a row to read its summary. Open **委派关系** to trace a request from sender to executor and inspect its receipt. Select an agent in the sidebar to filter the list, or **全部进展** to return to the overview.

![Read-only monitor showing Codex, DeepSeek Harness, and Pi tasks grouped by computer and project](docs/images/native-agent-reports.png)

For setup, permissions, and approvals, open the following management pages with `hmesh panel --admin`.

| Page | Use it to |
|---|---|
| **运行与进展** | See session summaries, the latest authorized reply preview, measured usage, and original receipts. Select an agent in the sidebar to view its reports. |
| **工作待办** | Handle local pairing requests, task and session approvals, tool permissions, and artifact acceptance. |
| **Agent 接入** | Connect local clients, enable reception, manage execution directories and reporting, and disconnect an agent. |
| **电脑与授权** | Pair computers, check connectivity, grant or revoke access, and share existing sessions. |

Managed sessions record progress from ACP. Native clients can also report with `mesh_report`, completion hooks, or a supported usage observer. Codex records completion status by default, and its latest reply preview is opt-in. Token totals, cache reads and writes, and costs are shown when the client reports them. Cache hit rates require comparable inputs. [Progress, usage, and privacy](docs/progress-reports.md)

## More documentation

| Topic | Guide |
|---|---|
| One-computer CLI walkthrough | [Quickstart](docs/quickstart-v0.md) |
| Requests, shared sessions, worktrees, and artifacts | [MCP tools](docs/mcp.md) |
| Upgrades, backup, and recovery | [Local reliability](docs/local-reliability.md) |
| Templates, workflows, and budgets | [Development workflows](docs/development-workflows.md) |
| Managed HTTP services and tunnels | [Managed services](docs/managed-services.md) |
| Wire protocol and compatibility | [Protocol](docs/protocol.md) |
| Test coverage and earlier separate-device checks | [Implementation status](docs/implementation-status.md) · [Two-node test plan](docs/local-agent-mesh-acceptance.md) |

## Development and validation

```sh
cargo fmt --all --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
cargo build --locked -p hmesh-cli -p hmesh-fixture
npm ci --ignore-scripts
npx playwright install chromium
npm run test:guided-onboarding
npm run test:progress-panel
node --test scripts/native-hosts.test.mjs
node scripts/live-sessions-smoke.mjs
node scripts/live-recovery-smoke.mjs
node scripts/monitor-smoke.mjs
```

The native path has been exercised on one Mac with three isolated daemons, Pi 1.4.0 and DSH Web 0.2.2-rc.5. A real Codex CLI used a scripted local model to drive MCP while Pi used a real model. Native delivery across physical Mac and Windows computers still needs validation. The 12 integration manifests describe individual entry points and their verification requirements. A manifest alone never opens an incoming connection.

The managed ACP suite uses isolated nodes and protocol fixtures without model calls. Real-client acceptance on one Mac used two separate loopback nodes to check all eight named products through onboarding, bidirectional delegation, disconnection, and reconnection. The macOS native folder dialog was also checked for adding two folders at once, making zero writes on cancel, and adding a folder after reopening.

## Status

HarnessMesh is an experimental 0.0.x project. CI tests macOS, Windows, and Linux. The panel is in Chinese. Agent processes run as the execution computer's user, so pair computers you own and choose directories you intend to make available. Use the [maintenance guide](docs/local-reliability.md) to back up an existing node before upgrading it.

## License

[Apache License 2.0](LICENSE) · [Third-party notices](THIRD_PARTY_NOTICES.md) · [Vulnerability reporting](SECURITY.md)
