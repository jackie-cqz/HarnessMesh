<h1 align="center"><img src="web/panel/brand.svg" width="32" height="32" alt="" align="absmiddle"> HarnessMesh</h1>

**English** | [简体中文](README_CN.md)

> **Early and experimental (0.0.x).** Tested on real Macs, and only partly on Linux and Windows. Pair only computers you own; see [Status](#status) and [SECURITY.md](SECURITY.md).

One place to work with the coding agents on all of your own computers. HarnessMesh talks to agents such as OpenCode, Claude Code, Codex, Pi, DeepSeek Harness, Hermes Agent, Kimi Code CLI and MiniMax Code over the [Agent Client Protocol](https://agentclientprotocol.com) (ACP). You chat with any of them from a local web panel, whichever computer it runs on. They can also hand work to each other, across computers, through a built-in MCP server.

![On studio, backend, a Pi agent, shows the login fix and the review it received from laptop.](docs/images/session.png)

<sub>These screenshots were taken on two loopback test nodes, studio and laptop, with real Pi and OpenCode agents calling models through a local gateway.</sub>

## What you get

- **One panel for every agent.** Start a session with any agent on this computer or a paired one, keep a multi-turn conversation, and follow its thinking, plan and tool calls as they happen. You can stop or close it at any time. Each session can switch model, mode and reasoning level between turns. Sessions are grouped by project, and the sessions your agents already have (Claude Code, Codex, OpenCode, Pi) are listed there too: open one to see its earlier conversation and keep going. To add a project, pick a folder in your computer's own folder dialog and see what each agent already has there.
- **Agents call each other.** Every session gets the HarnessMesh MCP server, so an agent can open a session with another agent (`mesh_send`), follow up, and read its reply (`mesh_wait`), even on another computer. Calls go at most three levels deep and never loop back to an agent already in the chain.
- **You stay in charge.** When an agent wants to edit a file or run a command, the question comes back to whoever opened the session: 允许一次 (allow once) or 拒绝 (reject). In sessions an agent opened, they are answered automatically; set the calling computer to `confirm` and they wait for you instead.
- **Pair a computer in two steps.** Paste the other computer's pairing code; it approves once with a six-character check code. On a LAN or VPN of your own it is quicker: choose the computer under 附近的电脑 (computers nearby) and type the 6-digit passcode on its screen. Then both sides can use each other's agents. Revoking a pairing closes the sessions that computer opened.
- **Still connected when the network changes.** LAN, Tailscale and host names work together: when a computer gets a new IP, its paired computers find it again; on a network you have not trusted it opens no port and only connects out; two computers both behind NAT go through a relay on a server of your own.
- **Model service per agent.** Each agent can use its own login, an API key, or a custom endpoint (31 provider presets). Keys stay on the execution computer. Pi, OpenCode, DSH, Kimi Code CLI and MiniMax Code can select Chat Completions, Responses or Anthropic Messages for a custom endpoint. See the [model service options](docs/local-panel.md#各-agent-可选的协议).
- **See where every agent stands.** The 进展 (progress) page lists what each agent on this computer and the paired ones is doing, grouped by computer and project: what it is working on, what it finished, where it is stuck or waits for you. Sessions HarnessMesh runs report on their own; Claude Code, Codex and any MCP client in a terminal report through a hook or `mesh_report` (see [progress reports](docs/progress-reports.md)).
- **Work beyond chat.** The 工作待办 (inbox) collects whatever waits for you. One-shot tasks come with artifact checks, templates and multi-stage workflows, and you can see usage per session and per project.

## Screens

**Choose an agent and its computer.** The **Agents** page lists backend (Pi) on studio and frontend (OpenCode) and reviewer (Pi) on laptop. Click **开会话** on the card for the agent you want.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/start-dark.png">
  <img src="docs/images/start.png" alt="Agents on studio and laptop, with the product icon, computer name and start-session button on each card">
</picture>

**The other computer sees who called it.** The reviewer session on laptop shows that studio's backend agent opened it, and the call chain studio → laptop.

![The reviewer session on laptop, opened by studio's backend agent](docs/images/delegated.png)

**Permission questions come back to you.** The frontend agent (OpenCode) on laptop asks to run `npm install react-loading-skeleton`. Studio opened the session, so the command and the **允许一次** (allow once) and **拒绝** (reject) buttons appear there.

![A permission request from an agent on another computer](docs/images/permission.png)

**Pair with a code.** On studio, open **配对新电脑 → 其他配对方式 → 粘贴对方的码** and paste laptop's pairing code. Studio displays a six-character check code. Enter it in the incoming request on laptop and click **批准**. Both computers finish pairing.

| 1. Send the request | 2. Approve on the other computer |
|---|---|
| ![The pairing dialog showing the check code](docs/images/pair-sent.png) | ![The incoming request with the check code typed in](docs/images/pair-approve.png) |

**Pairing nearby.** On a direct network, laptop shows a 6-digit passcode while its 配对新电脑 dialog is open. On studio, the same dialog lists laptop under 附近的电脑 (computers nearby); type the passcode and the two are paired, with nothing to approve.

| 1. laptop shows its passcode | 2. studio chooses laptop and types it |
|---|---|
| ![laptop's pairing dialog showing its 6-digit passcode](docs/images/nearby-passcode.png) | ![studio's pairing dialog listing laptop nearby, with the passcode typed in](docs/images/nearby-join.png) |

**Paired computers.** Laptop's card shows its address, connection status and visible agents. From studio you can open laptop's agent directory or require confirmation before its requests run on studio.

![Laptop is trusted and online. Its card shows the request policy and a button to view its remote agents.](docs/images/paired.png)

## How it works

```mermaid
flowchart LR
  subgraph A["Your computer"]
    panel["Panel in your browser<br/>127.0.0.1 only"] --> d1["hmesh daemon"]
    d1 <-->|ACP| a1["OpenCode · Claude Code<br/>Codex · Pi · DSH · Hermes"]
    a1 -.->|"MCP: mesh_send"| d1
  end
  subgraph B["A paired computer"]
    d2["hmesh daemon"] <-->|ACP| a2["its agents"]
  end
  d1 <==>|"mTLS: LAN · Tailscale"| d2
  d1 -.->|"when out of reach"| relay["hmesh relay<br/>on a server of your own"]
  relay -.-> d2
```

- Each computer runs one **daemon** (`hmesh daemon start`). It starts the agents you registered and keeps sessions, tasks and their events in a local SQLite database.
- A computer set up with **only MCP** runs the daemon too, but on 127.0.0.1 only: its agents call out, and nothing calls in.
- The **panel** (`hmesh panel`) listens on 127.0.0.1 only and opens with a private link printed in the terminal. Owner credentials stay in the CLI process.
- Computers always use TLS 1.3 with mutual authentication, and each side pins the other's certificate fingerprint. No SSH or cloud service is needed. How they find each other:

| Way | When | Notes |
|---|---|---|
| LAN, directly | On the same network | Listens on every interface but opens only to networks you trust; a connection from any other network is dropped before TLS |
| Tailscale | Computers in different places | Works alongside the LAN; only addresses Tailscale itself confirms count as Tailnet |
| Host name | LAN addresses that change | Paired computers tell each other their host names (by default `<name>.local`). macOS resolves `.local` itself, Linux needs Avahi with nss-mdns, Windows is not tested yet |
| Recognized on the LAN | The address changed and the name does not resolve | A computer that takes connections announces, on the networks it trusts, a mark only its paired computers can work out (`_hmesh-find._tcp`, a new one every 10 minutes, with no name or fingerprint) |
| Relay | Both behind NAT, or a Wi-Fi that keeps computers apart | Run `hmesh relay serve` on a server of your own; it passes on the TLS between the two computers and cannot read it |
| Address set by hand | None of the above | `hmesh peers address`, or 改地址 on the card in the panel |

A call to a paired computer tries the address that worked last, then the card's, then those set by hand, then those it was told, and takes the first that answers. It moves on only while the request has not been sent, so a write is never carried out twice. On a direct network, a computer with pairing open also announces itself to computers nearby over mDNS (`_hmesh._tcp`).

## Get started

You need:

- [Rust](https://rustup.rs) 1.90 or newer.
- To connect computers: [Tailscale](https://tailscale.com), a network they already share (a LAN, ZeroTier, WireGuard), or a server both can reach (see [docs/cloud-server.md](docs/cloud-server.md)).
- For a full install: at least one ACP agent you have installed and signed in to yourself.

### Choose how to set up each computer

Every computer runs the same `hmesh` program, set up one of two ways:

| | Only MCP (`--mcp-only`) | Full (`--full`) |
|---|---|---|
| Your agents here (Claude Code, Codex, …) call agents on other computers | ✓ | ✓ |
| Shares this computer's agents with paired computers | — | ✓ |
| Other computers can connect to it | No | Yes: LAN, Tailscale or a relay |
| Needs an ACP agent installed here | No | Yes |

Use only MCP on a laptop that just hands work to a stronger machine; use full on the machines that do the work.

```sh
git clone https://github.com/jackie-cqz/HarnessMesh.git
cd HarnessMesh
cargo build --release --locked -p hmesh-cli
./target/release/hmesh setup --mcp-only     # or: --full
```

`hmesh setup` finds how other computers reach this one (its Tailscale IP, or with `--network direct` one of its own addresses), creates the node in `~/.harnessmesh` and starts its daemon. With `--full` it also registers each ACP agent installed there. Before it changes anything outside HarnessMesh, it asks:

- whether to start the daemon at login (macOS and Windows);
- whether to add the MCP server to Claude Code (`claude mcp add -s user harnessmesh`) and to Codex (`~/.codex/config.toml`).

`--connect claude,codex` or `--connect none` answers the second question in advance, and `--startup` or `--no-startup` the first. With nobody to ask (no terminal, or `--json`), an unanswered question means no. Running setup again leaves what is already set up alone. Switching a computer from `--mcp-only` to `--full`, or to another network, later keeps its identity and its pairings.

**Without Tailscale.** Computers on a network they already share can connect directly: `hmesh setup --full --network direct`.

- It listens on every interface but opens only to networks you trust. Setup lists the networks the computer is on for you to pick (the one with the default route first); `--listen 192.168.1.20` trusts that address's network and `--trust 10.0.0.0/24` adds one; if Tailscale runs, it takes your Tailnet too when you agree (`--with-tailscale` answers in advance). With nobody to ask, it trusts only what those options name.
- A network is known by its subnet and its router's hardware address. When the hardware address cannot be read, it is trusted by its subnet only, and setup, `hmesh networks` and the panel say so: another network with the same subnet would count too.
- It accepts connections from private networks only unless you name others with `--allow-from`.
- When the computer's LAN address changes, paired computers hear of it within seconds, with no need to run setup again. On a network it has not trusted, `hmesh networks trust <subnet>` or 信任这个网络 (trust this network) in the panel opens it; `hmesh networks list` shows what is trusted.
- It answers pairing requests only for 10 minutes after you open 配对新电脑 on it (or run `hmesh pair show`).

An only-MCP computer needs no Tailscale at all; when setup does not find it, it uses the computer's own network.

`hmesh agent detect` lists available ACP executables. The panel can install the recommended Codex, Claude Code, Pi and DeepSeek Harness adapters on the execution computer, or use an existing command. Pi's adapter needs Pi itself installed; DeepSeek Harness needs Node.js 24.9+, and when the default `node` is older the panel uses a newer one it finds on this computer.

| Agent | Command HarnessMesh looks for | Install |
|---|---|---|
| OpenCode | `opencode` (runs `opencode acp`) | [opencode.ai](https://opencode.ai) |
| Claude Code | `claude-agent-acp` | `npm install -g @agentclientprotocol/claude-agent-acp` |
| Codex | `codex-acp` | `npm install -g @agentclientprotocol/codex-acp` |
| Pi | `pi-acp` | `npm install -g pi-acp` |
| DeepSeek Harness | `dsh --profile acp` | `npm install -g @deepseek-ai/dsh@0.2.2-rc.5` (Node.js 24.9+) |
| Hermes Agent | `hermes acp` (Windows: `hermes.exe acp`) | [Official installer for macOS, Linux and Windows](https://hermes-agent.nousresearch.com/docs/getting-started/installation) |
| Kimi Code CLI | `kimi acp` | [Kimi Code CLI installation](https://www.kimi.com/code/docs/en/kimi-code-cli/guides/getting-started.html) |
| MiniMax Code | `mcode acp` | [MiniMax Code installation](https://github.com/MiniMax-AI/minimax-code#quick-start) |
| Any other ACP agent | the command and arguments you give it | — |

On the computer that will run Hermes, use `hermes model` to configure its provider and model, then run `hermes acp --check` before registering the agent. If the check reports missing ACP dependencies, install the `acp` extra for that Hermes installation. [Hermes ACP guide](https://hermes-agent.nousresearch.com/docs/user-guide/features/acp)

### Pair the computers

Open the panel (`hmesh panel`) and go to **配对节点 → 配对新电脑** (paired computers → pair a new computer):

1. On both computers, expand **其他配对方式** (other pairing methods) if the dialog lists nearby computers. On computer B, select **本机配对码** (this computer’s pairing code) and copy it. On a direct network the dialog also shows how long B keeps pairing open.
2. On computer A, paste it in the same dialog and send the request. A shows a check code.
3. On B, type the check code and approve. A finishes by itself.

**On a direct network, computers nearby are listed.** While B has 配对新电脑 open, it shows a 6-digit passcode, and the same dialog on A lists B under **附近的电脑** (computers nearby). Choose B, type its passcode, and both computers are paired: nothing to approve. A passcode allows three tries and works once; after three wrong ones it ends, while the pairing code keeps working. Guest Wi-Fi and some routers block this lookup, and a computer on another subnet is not heard: type its IP address or host name under **其他配对方式 → 按地址配对** (other pairing methods → pair at an address) with the same passcode (without a port, 39880 is used), or use the pairing code above. On the command line: `hmesh pair nearby`, then `hmesh pair join <address>`, which asks for the passcode.

**Through a relay.** When two computers cannot reach each other at all (both behind NAT, or a company Wi-Fi that keeps computers apart), run a relay on a server both can reach:

1. On the server: `hmesh relay serve --listen 0.0.0.0:7443 --dir ~/hmesh-relay --public-address <public IP>:7443` prints a relay code (`hmesh relay show --dir ~/hmesh-relay` prints it again).
2. On the computer to be reached: run `hmesh relay use` and paste the relay code when asked, so its token stays out of your shell history. It keeps a connection to the relay open, also on a network it does not trust, and its paired computers get the relay with its address list.
3. To pair the first time: `hmesh pair show` there also prints a relay pairing code (`hmesh-relay://…`), which the panel and `hmesh pair request --code` (paste it when asked) take like any pairing code.

The relay sees which computers talk, when, and how much; it cannot read what they say or pass for either of them. A computer behind the relay takes only the computers it is paired with, and others only while it is pairing. Keep relay codes to yourself: whoever has one can use the relay; after you revoke a computer that had the relay code, give the relay a new token with `hmesh relay show --rotate-token`. So far this has been tried on one computer only, not on a real server. To run it on a cloud server, and for its limits on connections, see [docs/cloud-server.md](docs/cloud-server.md) and [docs/security.md](docs/security.md).

A computer set up with only MCP accepts no connections, so pairing always starts there: it is computer A. Two only-MCP computers cannot pair with each other. The [Tailscale guide](docs/quickstart-tailnet.md) has firewall notes and the command-line equivalents (`hmesh pair show`, `hmesh pair request --code`, `hmesh pair approve`).

### Try it on one computer

No Tailscale needed:

```sh
./target/release/hmesh agent detect
./target/release/hmesh panel --start-daemon
```

1. Open the link the panel prints.
2. On **Agents**, select **接入 Agent** (add an agent), choose the product, then select its default project. If the list is empty, use **前往添加项目** to add a local folder and return to setup.
3. Click **开会话** (start a session) on the agent’s card. Check the computer and project beneath the composer, then send your first message.

Registering an agent runs only an ACP `initialize` handshake. No model is called until you send a message. Data lives in `~/.harnessmesh`; pass `--data-dir /absolute/path` to use another directory.

Working on HarnessMesh itself? `node scripts/start-tailnet.mjs --name studio` (Node.js 20 or newer) builds the checkout and runs a full node in the foreground; see the [Tailscale guide](docs/quickstart-tailnet.md).

### Let your own agent use the mesh

Sessions started by HarnessMesh get the MCP tools automatically. `hmesh setup` adds them to Claude Code and Codex when you agree. To add them by hand:

```sh
claude mcp add -s user harnessmesh -- /absolute/path/to/hmesh mcp
```

```toml
# ~/.codex/config.toml
[mcp_servers.harnessmesh]
command = "/absolute/path/to/hmesh"
args = ["mcp"]
tool_timeout_sec = 660
```

On a computer set up with `hmesh setup`, the MCP server starts the daemon when it is not running. The seven tools and their limits are described in [MCP](docs/mcp.md).

## Security in brief

- **Pairing is the trust boundary.** Only paired computers see your agents. Unpaired or revoked computers can neither see nor reach them.
- **One approval, checked both ways.** The computer that asked trusts the other only after the other computer's owner approves and accepts its certificate.
- **Pinned certificates.** Every connection uses TLS 1.3 with a pinned certificate. Anonymous routes exist only for the pairing handshake.
- **Owner controls stay local.** The owner API and the panel listen on loopback only.
- **Only-MCP computers let nothing in.** They listen on loopback only and refuse every request from another computer, pairing requests included.
- **Direct networks open pairing on request.** A computer on a LAN or VPN of your own accepts connections only from the networks it allows, and answers pairing requests only for 10 minutes after you open 配对新电脑 on it. Only then does it announce itself nearby. A name heard on the network proves nothing; the one-time passcode on its screen does, checked with SPAKE2 so a wrong guess teaches nothing that could be tried offline.
- **Open only to trusted networks.** On a computer listening on every interface, a connection from a network you have not trusted is dropped before TLS, and open connections close when a network stops being trusted. Carrier and hotel Wi-Fi also hand out 100.64 addresses; only those Tailscale itself confirms count as Tailnet.
- **The finding mark gives nothing away.** Only paired computers can work it out; it changes every 10 minutes and carries no name or fingerprint. Revoking a pairing changes the key behind it.
- **A relay cannot read anything.** Through a relay, the two computers still talk TLS to each other and the relay only passes bytes on. Relay codes and tokens stay out of logs and are read from standard input.
- **Per-computer access mode.** Each paired computer is either `auto` (its sessions start right away) or `confirm` (you approve first): `hmesh peers access <peer> confirm`.
- **Keys stay put.** Model keys never leave the agent's computer and are not shown again after saving. HarnessMesh does not read agents' own credential files.

**Limits.** Agents run as your user. If you allow an agent to run shell commands, it can do anything you can on that computer, including using HarnessMesh as the owner. The six-character check code guards against approving the wrong request, not against a determined attacker on the same network (your tailnet or LAN): when it matters, compare the full fingerprint with `hmesh pair approve --expect-fingerprint`. Details are in [security](docs/security.md).

## Documentation

| Topic | Document |
|---|---|
| The panel, page by page | [docs/local-panel.md](docs/local-panel.md) |
| Agents calling agents (MCP tools, limits, manual setup) | [docs/mcp.md](docs/mcp.md) |
| Two computers over Tailscale, or directly on a LAN or VPN | [docs/quickstart-tailnet.md](docs/quickstart-tailnet.md) |
| Two computers behind NAT, through a cloud server | [docs/cloud-server.md](docs/cloud-server.md) |
| Command-line walkthrough on one computer | [docs/quickstart-v0.md](docs/quickstart-v0.md) |
| Security model | [docs/security.md](docs/security.md) |
| Tasks, templates, workflows, usage and budgets | [docs/development-workflows.md](docs/development-workflows.md) |
| Backups, upgrades, worktrees and queueing | [docs/local-reliability.md](docs/local-reliability.md) |
| Managed HTTP services and tunnels | [docs/managed-services.md](docs/managed-services.md) |
| Prebuilt runtime packages (no Rust needed) | [docs/runtime-packages.md](docs/runtime-packages.md) |
| Wire protocol | [docs/protocol.md](docs/protocol.md) |
| What is built and what has been accepted on real hardware | [docs/implementation-status.md](docs/implementation-status.md) |

## Development

```sh
cargo fmt --all --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
cargo build --locked -p hmesh-cli -p hmesh-fixture
npm ci && npx playwright install chromium
npm run test:panel   # and test:sessions-panel, test:pairing-panel, …
```

None of the checks call a model or read your agent configuration. They use `test-support/hmesh-fixture`, a scripted ACP agent; a run with it never counts as a real agent run. A real agent run needs a separate, explicit opt-in and your own credentials.

## Status

Version 0.0.2. Developed on macOS; the CI workflow covers macOS, Windows and Linux. The panel's interface is in Chinese. Runtime packages are unsigned development builds without an installer or automatic updates.

## License

Apache License 2.0; see [LICENSE](LICENSE). Notices for code and icons from other projects are in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md). To report a vulnerability, see [SECURITY.md](SECURITY.md).
