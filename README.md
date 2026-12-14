<p align="center"><img src="docs/images/harnessmesh.svg" width="112" height="112" alt=""></p>

<h1 align="center">HarnessMesh</h1>

<p align="center"><strong>English</strong> · <a href="README_CN.md">简体中文</a></p>

<p align="center"><strong>Let coding agents delegate work across your computers.</strong></p>

Working in Pi on a Mac but need a Windows SDK? Ask Pi to find a workstation with that SDK and run tests on the changes you approve. If you disconnect, use the original request ID to retrieve the report.

Already investigated a failure in DeepSeek Harness? Pi can ask that shared session a follow-up without copying the conversation into a new chat.

HarnessMesh gives your existing clients [MCP](https://modelcontextprotocol.io/) tools for discovery, delegation, and results. Each computer controls its projects, credentials, and permissions. Peers can connect directly over a LAN or Tailscale without a central server.

[Try it locally](#try-it-locally) · [Connect two computers](#connect-two-computers) · [Use an open session](#use-an-open-session) · [Supported agents](#supported-agents) · [Development](#development)

![Read-only monitor showing waiting and running tasks for Codex, DeepSeek Harness, and Pi, grouped by computer and project](docs/images/native-agent-reports.png)

## Choose where the work runs

| You want to… | Send the request to | Start with |
| --- | --- | --- |
| Ask a follow-up using an existing conversation | A verified, shared Pi or DeepSeek Harness window. Remote turns have tools disabled. | Pi's `/mesh` or the `mesh_live_session` MCP tool |
| Read code, edit files, or continue an authorized session | An agent running through [ACP](https://agentclientprotocol.com/) with the receiving computer's project and tool permissions | `mesh_list_agents`, `mesh_send`, `mesh_wait` |
| Test an exact revision in a specific environment | A computer with a registered test recipe that runs in an isolated Git worktree | `mesh_find_candidates`, `mesh_preflight_task`, `mesh_submit_task` |

A receiver can also enable a [separately verified Pi background worker](docs/integrations.md#4-验证后台恢复). If a shared window goes offline, HarnessMesh won't redirect its request to a worker or another window with the same name.

## Try it locally

Start with two agents on one computer. This example uses Codex to send a message and Pi to answer it. Install and sign in to both clients first. **An agent that only sends work needs just the MCP connection.**

### 1. Start the local node

**Prebuilt.** Download the macOS arm64 or Windows x64 artifact from a successful [Native runtime build](https://github.com/jackie-cqz/HarnessMesh/actions/workflows/packages.yml?query=branch%3Amain). Unpack the [development package](docs/runtime-packages.md) and run `start-mac.command` or `start-windows.ps1`.

**From source.** With Rust 1.90 installed, run the following commands.

```sh
git clone https://github.com/jackie-cqz/HarnessMesh.git
cd HarnessMesh
cargo build --release --locked -p hmesh-cli
./target/release/hmesh daemon ensure --init
```

This starts an independent background daemon and creates a loopback node on first use. Run `hmesh panel` to watch activity if needed. Keep its local access link private.

The examples below use `hmesh` for the binary. From a source checkout, use `./target/release/hmesh` on macOS or Linux and `.\target\release\hmesh.exe` on Windows. The package launchers use the package's `data` directory by default. Pass `--data-dir <absolute-path>` to use that same directory from the CLI. [Back up an existing node before upgrading.](docs/local-reliability.md#离线备份与恢复)

### 2. Connect the two agents

Preview the change with `hmesh --json integrations install codex`. Review it and repeat with `--confirm HASH` using the confirmation from the preview. Reload MCP in Codex and find the profile ID with `hmesh native profiles`.

Use an existing test folder and replace uppercase arguments with the IDs from each step. Skip installation if Pi already has its ACP adapter.

```sh
hmesh agent verify-mcp PROFILE_ID
hmesh native scope PROFILE_ID local
hmesh agent install pi
hmesh --json project add "/absolute/path/to/test-project"
hmesh --json agent prepare pi --project PROJECT_ID
hmesh agent verify AGENT_ID --allow-model
hmesh task watch TASK_ID
```

Verification calls the model. After it succeeds, run `hmesh native receive AGENT_ID enable` and check `hmesh agent status pi`.

In Codex, ask for the following.

> Use HarnessMesh to list available agents. Find Pi on this computer and open a session in the test project. If several projects are available, ask me which one to use. Save the request ID before sending. Ask Pi to reply only with HMESH_OK, then show me the request ID and Pi's exact reply.

Check the request ID and `HMESH_OK`. For pending approvals, use `hmesh inbox` on the receiver and inspect the request before approval. Previews and ACP handshakes make no model calls. [CLI management](docs/local-panel.md)

If Codex connects but cannot delegate, run [`hmesh doctor --as codex`](docs/mcp.md#按调用身份诊断) to check the client binding, running builds and delegation scope.

## Connect two computers

Use a separate `--data-dir` for a network node if you tried the loopback example. Use that directory for all subsequent commands, or keep the existing directory of a network node. For delegation in both directions choose `--full` on both.

| How this computer participates | Command |
| --- | --- |
| Receive over a LAN or existing VPN | `hmesh setup --full --network direct` |
| Receive over a signed-in Tailscale network | `hmesh setup --full --network tailscale` |
| Only send work to other computers | `hmesh setup --mcp-only` |

### Pair the computers

1. Run `hmesh pair show` on the receiver. Run `hmesh pair request --code` on the sender and paste the code at the prompt. A send-only node must initiate pairing.
2. On the receiver run `hmesh inbox`, independently check the sender’s `node show` fingerprint, then run `hmesh inbox approve pair:REQUEST_ID --expect-fingerprint FINGERPRINT`.
3. On each computer use `hmesh peers list` and `hmesh native discovery PEER_ID enable`. On the sender run `hmesh native scope PROFILE_ID cross-computer --discoverable`. On the receiver run `hmesh native live device PEER_ID enable` and `hmesh peers access PEER_ID confirm` to require approval.

Pairing establishes device identity. The receiver separately controls who can send work, read session content, or retrieve artifacts. Peers use mutual TLS with pinned certificates. [LAN and Tailscale](docs/quickstart-tailnet.md) · [Optional self-hosted relay](docs/cloud-server.md) · [Security](docs/security.md)

### Test uncommitted Mac changes on Windows

Register the project and a [fixed test recipe](docs/mcp.md#固定测试配方) on Windows. Authorize the required inputs and artifact paths. On the Mac, [find a candidate](docs/mcp.md#按项目和能力发现-agent) by project, OS, SDK, and Git commit.

Review the selected files and patch digest before submission. The receiver applies the approved input in an isolated worktree and runs its local recipe. Use `mesh_verify_task` to check the outcome and `mesh_get_artifacts` to retrieve the authorized report. [Patch handoff](docs/mcp.md#交接未提交的-git-改动) · [Three-node test evidence](docs/evidence/agent-network-mac-2026-12-12/README.md)

Native profiles can use [`mesh_route`](docs/mcp.md#自动选择执行端) to select a qualified executor. It previews by default and asks you to choose between equally suitable targets. After dispatch, subscribe to status changes with [`mesh_events`](docs/mcp.md#订阅结果通知). Use `hmesh events --as codex list` to catch up on unread notifications after reconnecting.

Follow availability and capability changes with [`mesh_watch`](docs/mcp.md#动态发现) or `hmesh agent-network watch --as pi --file query.json`. After a pinned task succeeds, [`hmesh workspace pull`](docs/mcp.md#取回工作区改动) previews the executor’s changes against the approved input. Applying them requires the local owner's confirmation and a current `task.diff` grant.

## Use an open session

Follow the [native host guide](docs/native-hosts.md) to load the plugin. The receiver verifies one specific window and shares it with a source computer and agent profile. Returning reply text requires permission from both the host and the share.

Run these commands one at a time in an idle, registered Pi session with the extension loaded. Check that entry 1 is the intended session before sending. Use the request ID returned by `send` in the last command.

```text
/mesh find <target-node-uuid>
/mesh send 1 What did the last three failing tests have in common?
/mesh get <target-node-uuid> <request-uuid>
```

The selection expires after 60 seconds. Run `find` again if it expires. By default, you fetch results on demand. Pi can also opt into notifications, delivery to the original conversation, or waking that session. Waking it may trigger an additional model call. MCP clients such as Codex can use `mesh_live_session` with `find`, `send`, and `get`. [Delivery and recovery](docs/live-delivery.md)

## Track work and recover results

With the daemon running, start the read-only monitor with `hmesh panel` or specify a port with `hmesh panel --port 38901`. Closing it leaves tasks running. Change language and appearance in Settings. [Operations guide](docs/local-panel.md)

Select an agent in the sidebar to filter the list. **Current work** shows running and waiting work, **Recent results** shows finished work, and **Delegations** shows who sent work where. Expand a row to read its summary or receipt.

**After a disconnect, look up the original request first.** Sending the same work under a new ID can run it twice.

| What you need | On the sending computer |
| --- | --- |
| A shared window's result | Use `/mesh get` or `mesh_live_session` with `get` and the original target node. |
| A managed turn or task receipt | Use `hmesh request show REQUEST_ID --include-result` or `mesh_get_request`. For an active turn, use `mesh_wait`. |
| A missing managed request ID | Use `hmesh request list` or `mesh_list_requests` to list local records. |

Reply previews respect current permissions. The monitor shows reported tokens, cache reads and writes, and costs. Missing values stay unknown. [Usage and privacy](docs/progress-reports.md) · [MCP reference](docs/mcp.md)

## Supported agents

`hmesh --json integrations list` lists the 12 built-in manifests. Run `hmesh --json integrations probe pi` to see what this computer can use and which checks are missing. Each receiving mode requires separate verification.

| Product | Managed ACP receiver | MCP setup for sending | Shared native window |
| --- | --- | --- | --- |
| Pi | `pi-acp` | Review and apply | Pi extension |
| DeepSeek Harness | `dsh --profile acp` | Web profile patch | DSH Web plugin |
| Codex | `codex-acp` | Review and apply | — |
| Claude Code | `claude-agent-acp` | Review and apply | — |
| OpenCode | `opencode acp` | Review and apply | — |
| Hermes Agent | `hermes acp` | Manual import | — |
| Kimi Code CLI | `kimi acp` | Manual import | — |
| MiniMax Code | `mcode acp` | Manual import | — |
| ZCode, TRAE, Qoder, WorkBuddy | — | Manual import | — |

A dash means the integration doesn't offer that entry point. Pi, Codex, and Claude Code use separate ACP adapters. DeepSeek Harness requires Node.js 24.9 or newer. You can register other ACP clients by command. [Versions and limits](docs/integrations.md) · [Install an adapter](docs/local-panel.md#安装-acp-适配器) · [Manual MCP setup](docs/mcp.md#手动接入)

## Development

HarnessMesh is experimental. CI covers Linux, macOS, and Windows. Native window delivery has been tested with Pi 1.4.0 and DSH Web 0.2.2-rc.5 on isolated nodes on one Mac. This path still needs a physical Mac-to-Windows test.

These checks use temporary nodes and fixtures without paid model calls.

```sh
cargo test --locked --workspace
cargo build --locked -p hmesh-cli -p hmesh-fixture
node scripts/live-sessions-smoke.mjs
node scripts/live-recovery-smoke.mjs
npm ci --ignore-scripts
node scripts/management-smoke.mjs
npx playwright install chromium
node scripts/monitor-smoke.mjs
```

[Full CI](.github/workflows/ci.yml) · [Protocol](docs/protocol.md) · [CLI and monitor](docs/local-panel.md) · [Upgrades and recovery](docs/local-reliability.md) · [Workflows](docs/development-workflows.md) · [Managed HTTP services](docs/managed-services.md)

[Apache License 2.0](LICENSE) · [Third-party notices](THIRD_PARTY_NOTICES.md) · [Report a vulnerability](SECURITY.md)
