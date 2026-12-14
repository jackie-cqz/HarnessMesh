<p align="center"><img src="docs/images/harnessmesh.svg" width="112" height="112" alt=""></p>

<h1 align="center">HarnessMesh</h1>

<p align="center"><a href="README.md">English</a> · <strong>简体中文</strong></p>

<p align="center"><strong>让不同电脑上的编程 Agent 互相派活。</strong></p>

你在 Mac 上用 Pi 改代码，项目需要的 SDK 却只装在 Windows 工作站上。让 Pi 找到符合条件的电脑，把你选中的改动送过去跑测试。中途笔记本断网了，重连后用原请求号就能查进度、取报告。

如果 DeepSeek Harness 已经在另一个窗口里排查过问题，你也可以让 Pi 直接追问那个已共享的会话，省去复制整段对话的麻烦。

HarnessMesh 通过 [MCP](https://modelcontextprotocol.io/) 让现有客户端发现其他 Agent、派活和查收结果。每台电脑自己管理项目、登录和权限。电脑之间可以走局域网或 Tailscale，直连无需中心服务器。

[单机试用](#单机试用) · [连接两台电脑](#连接两台电脑) · [使用已打开的会话](#使用已打开的会话) · [支持的 Agent](#支持的-agent) · [开发与验证](#开发与验证)

![运行与进展按电脑和项目列出 Codex、DeepSeek Harness 和 Pi 的任务，显示等待和执行状态](docs/images/native-agent-reports.png)

## 先选工作交给谁

| 要做的事 | 交给哪里 | 怎么发起 |
| --- | --- | --- |
| 根据刚才的对话追问结论 | 对方验证并共享的 Pi 或 DeepSeek Harness 窗口。远程轮次关闭工具调用 | Pi 的 `/mesh`，或 MCP 工具 `mesh_live_session` |
| 进入项目读代码、改文件，或继续获准的会话 | 通过 [ACP](https://agentclientprotocol.com/) 接单的 Agent，在执行端允许的目录和工具范围内工作 | `mesh_list_agents`、`mesh_send`、`mesh_wait` |
| 在指定环境测试一份确定的代码，取回可核验的报告 | 已登记固定测试配方的电脑，在独立 Git 工作树执行 | `mesh_find_candidates`、`mesh_preflight_task`、`mesh_submit_task` |

接收端还可以单独启用[经过验证的 Pi 后台执行](docs/integrations.md#4-验证后台恢复)。已共享的窗口离线时，原请求不会自动转给后台或同名窗口。

## 单机试用

先在一台电脑上用两个不同的 Agent 跑通一次委派。以下用 Codex 发起、Pi 接单。两个客户端都需要在本机安装并登录。**只发起委派的 Agent 接入 MCP 即可。**

### 1. 启动本机节点

**使用开发包。** 在 [Native runtime 构建记录](https://github.com/jackie-cqz/HarnessMesh/actions/workflows/packages.yml?query=branch%3Amain)里选择一次成功的构建，下载 macOS arm64 或 Windows x64 产物。按[运行包说明](docs/runtime-packages.md)解压，运行 `start-mac.command` 或 `start-windows.ps1`。

**从源码构建。** 安装 Rust 1.90 后运行以下命令。

```sh
git clone https://github.com/jackie-cqz/HarnessMesh.git
cd HarnessMesh
cargo build --release --locked -p hmesh-cli
./target/release/hmesh daemon ensure --init
```

首次启动创建仅限本机的节点，Daemon 在后台独立运行。想查看进度时可另开终端运行 `hmesh panel`。浏览器访问链接包含令牌，请勿分享。

下文用 `hmesh` 指代可执行文件，源码构建后在 macOS / Linux 用 `./target/release/hmesh`，Windows 用 `.\target\release\hmesh.exe`。开发包启动器默认用包内 `data` 目录，手动运行命令时用 `hmesh --data-dir <同一目录的绝对路径> …` 访问原节点。已有节点升级前请先[备份](docs/local-reliability.md#离线备份与恢复)。

### 2. 接入两个 Agent

先用 `hmesh --json integrations install codex` 预览。核对后追加 `--confirm HASH`，其中 HASH 为预览返回的确认值。让 Codex 重新加载 MCP，通过 `hmesh native profiles` 找到配置档 ID。

下面的命令使用已有的测试目录。将大写参数替换为实际返回值。Pi 已有 ACP 适配器时可跳过安装。

```sh
hmesh agent verify-mcp PROFILE_ID
hmesh native scope PROFILE_ID local
hmesh agent install pi
hmesh --json project add "/absolute/path/to/test-project"
hmesh --json agent prepare pi --project PROJECT_ID
hmesh agent verify AGENT_ID --allow-model
hmesh task watch TASK_ID
```

验证会调用模型。成功后运行 `hmesh native receive AGENT_ID enable`，用 `hmesh agent status pi` 确认接单状态。

回到 Codex，发送以下请求。

> 请用 HarnessMesh 列出可接单的 Agent。找到本机的 Pi，在刚才授权的测试项目中新建会话，请它只回复 HMESH_OK。若有多个项目，先让我选。发出前保存请求号，最后把请求号和 Pi 的原回复给我。

核对请求号与 `HMESH_OK`。待审批时在执行端运行 `hmesh inbox`，核对具体请求再批准。配置预览与 ACP 握手不调用模型。[接入、目录与解除](docs/local-panel.md#接入本机-agent)

如果 Codex 已连接却看不到可用 Agent，运行 [`hmesh doctor --as codex`](docs/mcp.md#按调用身份诊断) 核对配置、运行版本和委派范围。

## 连接两台电脑

本机试用的回环节点不能直接切换为联网节点。请给联网节点选择独立的 `--data-dir`，后续命令使用相同目录。已有联网节点可沿用原目录。需要双向派活时两端都选 `--full`。

| 使用方式 | 命令 |
| --- | --- |
| 同一局域网或已有 VPN | `hmesh setup --full --network direct` |
| 已登录 Tailscale 的电脑 | `hmesh setup --full --network tailscale` |
| 这台电脑只向外派活 | `hmesh setup --mcp-only` |

### 配对电脑

1. 接收端运行 `hmesh pair show`，发起端运行 `hmesh pair request --code`，按提示输入配对码。仅发起节点须主动配对。
2. 接收端运行 `hmesh inbox`，独立核对发起端 `node show` 的指纹，再执行 `hmesh inbox approve pair:REQUEST_ID --expect-fingerprint FINGERPRINT`。
3. 双方用 `hmesh peers list` 查对端 ID，分别运行 `hmesh native discovery PEER_ID enable`。发起端执行 `hmesh native scope PROFILE_ID cross-computer --discoverable`，接收端执行 `hmesh native live device PEER_ID enable`，用 `hmesh peers access PEER_ID confirm` 设置人工审批。

配对确认电脑身份。能否派活、能否读取会话正文、能否取回工件，分别由接收端控制。节点之间使用固定证书的双向 TLS。[局域网与 Tailscale](docs/quickstart-tailnet.md) · [可选自建中继](docs/cloud-server.md) · [安全边界](docs/security.md)

### 把 Mac 上未提交的改动交给 Windows 测试

在执行端先登记项目和[固定测试配方](docs/mcp.md#固定测试配方)，授权所需的输入和工件路径。发起端可以按项目、操作系统、SDK 和 Git commit [查找满足条件的执行端](docs/mcp.md#按项目和能力发现-agent)。

提交前审阅选中的文件和补丁摘要。执行端在独立工作树应用已确认的输入，按本机配方运行。完成后用 `mesh_verify_task` 核对结果，用 `mesh_get_artifacts` 取回已授权的报告。[交接未提交改动](docs/mcp.md#交接未提交的-git-改动) · [三节点验收记录](docs/evidence/agent-network-mac-2026-12-12/README.md)

原生 Agent 可以通过 [`mesh_route`](docs/mcp.md#自动选择执行端) 自动选择满足条件的执行端。默认只预览，多个同等候选时由你选择。派发后用 [`mesh_events`](docs/mcp.md#订阅结果通知) 订阅原请求的状态，重连后可用 `hmesh events --as codex list` 查看未读通知。

用 [`mesh_watch`](docs/mcp.md#动态发现) 或 `hmesh agent-network watch --as pi --file query.json` 跟踪节点上下线和 Agent 能力变化。固定提交的任务成功后，用 [`hmesh workspace pull`](docs/mcp.md#取回工作区改动) 预览执行端在输入基础上新增的改动。应用前需要本机用户确认和有效的 `task.diff` 授权。

## 使用已打开的会话

如果希望对方沿用之前的对话，先按[原生会话接入指南](docs/native-hosts.md)加载插件。执行端验证具体窗口，并把它共享给指定的来源电脑和 Agent 配置档。需要返回正文时，宿主和共享授权都要允许。

在已加载扩展、完成登记且空闲的 Pi 会话里逐行执行。将占位符替换为实际 ID，核对 `find` 列出的第 1 项确实是目标后再发送。最后一行用 `send` 返回的请求号。

```text
/mesh find <目标节点 UUID>
/mesh send 1 刚才排查的三个失败用例，有什么共同点？
/mesh get <目标节点 UUID> <请求 UUID>
```

选择凭据有效期为 60 秒。过期后重新 `find`。默认主动查收，Pi 也可以分别授权通知、将结果写回原会话或唤醒原会话。唤醒可能触发额外模型调用。Codex 等 MCP 客户端可用 `mesh_live_session` 的 `find`、`send`、`get` 操作。[回传方式与恢复规则](docs/live-delivery.md)

## 跟进进度与找回结果

在 Daemon 运行时用 `hmesh panel` 启动只读监控，或用 `hmesh panel --port 38901` 指定端口。关闭监控不停止任务。设置中可以更改语言和主题。[CLI 管理与监控](docs/local-panel.md)

在左侧选择 Agent 可以筛选任务。「当前任务」包含执行中和等待中的工作，「近期结果」列出已结束的工作，「委派关系」显示发起电脑和执行电脑。点击一行展开摘要或原回执。

**遇到断线，先查原请求号。** 换号重发可能导致重复执行。

| 要找的记录 | 从发起端查询 |
| --- | --- |
| 共享原生会话 | `/mesh get` 或 `mesh_live_session` 的 `get`，保留原目标节点 |
| 受管会话或任务 | `hmesh request show REQUEST_ID --include-result` 或 `mesh_get_request`。等待一轮回复用 `mesh_wait` |
| 受管请求号丢失 | `hmesh request list` 或 `mesh_list_requests` 列出本机保留的近期请求 |

回复预览受当前权限限制。Token、缓存读写和费用只展示实际采集值，缺失数据不会算成零。[用量与隐私](docs/progress-reports.md) · [MCP 工具参考](docs/mcp.md)

## 支持的 Agent

`hmesh --json integrations list` 列出内置的 12 份集成清单。`hmesh --json integrations probe pi` 可检查本机 Pi 的可用能力和缺少的条件。每种接单方式都要单独验证。

| 产品 | 受管 ACP 接单 | MCP 发起端接入 | 共享已打开的原生会话 |
| --- | --- | --- | --- |
| Pi | `pi-acp` | 预览后写入 | Pi 扩展 |
| DeepSeek Harness | `dsh --profile acp` | 写入 Web 配置 | DSH Web 插件 |
| Codex | `codex-acp` | 预览后写入 | — |
| Claude Code | `claude-agent-acp` | 预览后写入 | — |
| OpenCode | `opencode acp` | 预览后写入 | — |
| Hermes Agent | `hermes acp` | 手动导入 | — |
| Kimi Code CLI | `kimi acp` | 手动导入 | — |
| MiniMax Code | `mcode acp` | 手动导入 | — |
| ZCode、TRAE、Qoder、WorkBuddy | — | 手动导入 | — |

「—」表示该集成未提供这一入口。Pi、Codex 和 Claude Code 的 ACP 适配器单独安装。DeepSeek Harness 需要 Node.js 24.9 或更高版本。其他 ACP 客户端可手动指定启动命令。[产品版本与限制](docs/integrations.md) · [安装适配器](docs/local-panel.md#安装-acp-适配器) · [手动接入 MCP](docs/mcp.md#手动接入)

## 开发与验证

项目处于实验阶段。只读监控支持简体中文和英文，默认跟随系统，可在左下角「设置」切换。CI 覆盖 Linux、macOS 和 Windows。原生窗口接单已在一台 Mac 的隔离节点上验证，使用 Pi 1.4.0 和 DSH Web 0.2.2-rc.5。该路径的 Mac 与 Windows 物理双机验收仍待完成。

以下回归使用临时节点和测试替身，不调用付费模型。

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

[完整 CI](.github/workflows/ci.yml) · [协议](docs/protocol.md) · [CLI 管理与监控](docs/local-panel.md) · [升级和恢复](docs/local-reliability.md) · [开发工作流](docs/development-workflows.md) · [受管 HTTP 服务](docs/managed-services.md)

[Apache License 2.0](LICENSE) · [第三方声明](THIRD_PARTY_NOTICES.md) · [报告安全问题](SECURITY.md)
