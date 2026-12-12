<h1 align="center"><img src="web/panel/brand.svg" width="32" height="32" alt="" align="absmiddle"> HarnessMesh</h1>

<p align="center"><a href="README.md">English</a> · <strong>简体中文</strong></p>

HarnessMesh 让你自己的电脑上的编程 Agent 互相派活。你可以在笔记本的 Pi 里请工作站的 DeepSeek Harness 跑项目测试，再用原请求 ID 找回结果。同一台电脑上的不同 Agent 也能用同样的方式协作。

通过 MCP 或 Pi 的 `/mesh` 命令，可以把工作交给已经打开的 Pi 或 DeepSeek Harness 会话。接单端选择共享哪个窗口、允许哪个来源使用。Pi 也可以单独开启经过验证的后台执行。原有的 [ACP](https://agentclientprotocol.com) 受管执行继续可用。

Daemon 已运行时，`hmesh panel` 默认打开只读监控。`hmesh panel --admin` 可进入兼容管理界面。下方用于首次设置的 `panel --start-daemon` 也会打开管理界面。[原生会话接单](docs/native-hosts.md) · [集成包](docs/integrations.md) · [交付与恢复](docs/live-delivery.md)

![HarnessMesh Agent 接入面板展示 MCP 发起与 ACP 接单的步骤](docs/images/native-profile-onboarding.png)

## 能做什么

- **在原生客户端派活。** 查找获准的 Agent 和项目，新开会话，或续接你有权限使用的已有会话。
- **按电脑授权。** 通过局域网或 Tailscale 配对，由执行电脑决定哪台设备可以派任务和开会话，以及是否需要先审批。
- **跟进并找回结果。** 查看运行状态、最近一条获准的回复预览、实际用量和原请求回执。遇到断线时用同一个请求 ID 查询。
- **把指定版本交给另一台电脑测试。** 预检 Git commit，把选定的未提交改动交给隔离工作树，再从原请求取回核验过的工件。
- **集中接入和解除。** 每个节点的同款受支持 Agent 使用一个主身份，面板分别展示 MCP 发起和 ACP 接单的步骤与状态。

## 快速开始

macOS arm64 与 Windows x64 可从 [运行包工作流](docs/runtime-packages.md) 下载开发包。从源码构建需要 Rust 1.90 或更新版本。

```sh
git clone https://github.com/jackie-cqz/HarnessMesh.git
cd HarnessMesh
cargo build --release --locked -p hmesh-cli
./target/release/hmesh panel --start-daemon
```

Windows 使用 `target\release\hmesh.exe`。打开终端打印的完整本机链接。新节点按回环模式启动，适合先在单机试用。可加 `--data-dir <绝对路径>` 使用独立节点目录。面板监听 127.0.0.1，启动链接带本机 owner 访问权限，请留在本机使用。

### 接入发起端

1. 打开「Agent 接入 → 接入 Agent」，选择已安装的产品。
2. 在「委派与授权 → 发起委派」预览并确认 MCP 接入。需要手动配置的产品先创建本机配置档，再在原生客户端添加 HarnessMesh。
3. 重新载入原生客户端。连上后，把委派范围设为「仅本机」或「允许跨电脑」。新配置档的委派权限默认关闭。

面板按需检查所选产品。`hmesh agent inventory` 查看已有扫描结果，`hmesh agent scan` 主动扫描。只发起委派时接通 MCP 即可。 [MCP 接入与命令](docs/mcp.md)

### 开启接单

1. 展开「接收委派」并选择项目目录。可以登记多个本机目录，并设定一个默认会话目录。在 macOS 原生弹窗里按住 **⌘** 可以一次选中多个文件夹。
2. 如果面板提示缺少 ACP 适配器，先安装，再点「检查 ACP 并登记」。
3. 点「验证运行」，通过后点「确认开启接单」。配置检查和握手无需调用模型，运行验证和实际派活会使用执行端 Agent 的模型与凭据。

同机 Agent 按发起端的委派范围调用已开启接单的本机 Agent。跨机使用时，在执行电脑为配对设备开启任务与会话授权。使用已有会话需要执行端显式共享相应权限。 [接入流程](docs/local-panel.md#接入本机-agent) · [已有会话共享](docs/mcp.md#共享已有会话)

### 派第一单

在发起端的原生客户端里，让 Agent 使用 HarnessMesh MCP 工具。

1. 用 `mesh_list_agents` 查找目标，从结果里取 Agent 的 `ref` 和可用项目。
2. 用 `mesh_send` 传入 `agent`、`project` 和 `message`，保存返回的请求 ID。续接已有会话时传入获准的 `node_id` 与 `session_id`。
3. 用同一个 `request_id` 调用 `mesh_wait`。如果对方启用了审批，在执行电脑的「工作待办」批准。也可以在「运行与进展」打开原请求回执。

有结构化任务、Git 改动或工件交付时，可用 [任务和工件工具](docs/mcp.md#结构化任务与回执)。

## 支持的 Agent

MCP 是发起端接入方式，ACP 是接单时在执行电脑运行的命令。

| Agent | ACP 命令 | MCP 接入 |
|---|---|---|
| OpenCode | `opencode`（`opencode acp`） | 面板写入原生配置 |
| Claude Code | `claude-agent-acp` | 面板写入原生配置 |
| Codex | `codex-acp` | 面板写入原生配置和完成通知 |
| Pi | `pi-acp` | 面板写入当前 Pi 配置 |
| DeepSeek Harness | `dsh`（`dsh --profile acp`） | 面板写入 Web 配置的 MCP patch |
| Hermes Agent | `hermes`（`hermes acp`） | 在客户端手动配置 stdio MCP |
| Kimi Code CLI | `kimi`（`kimi acp`） | 在客户端手动配置 stdio MCP |
| MiniMax Code | `mcode`（`mcode acp`） | 在客户端手动配置 stdio MCP |
| 其他 ACP Agent | 自行填写命令和参数 | 取决于客户端 |

Pi、Codex 和 Claude Code 使用独立 ACP 适配器，面板可安装推荐版本。DeepSeek Harness 也可在面板安装执行运行时，需要 Node.js 24.9 或更新版本。其余列名产品通过自己的 CLI 提供 ACP。模型在原生客户端配置，受支持的独立执行设置可用 `hmesh agent service` 管理。 [适配器与运行时](docs/local-panel.md#安装-acp-适配器) · [手动 MCP 接入](docs/mcp.md#手动接入)

切换同款产品的客户端配置需要确认并重新授权。解除时，进入 Agent 的「接入检查」，点「解除接入」。HarnessMesh 会撤销凭据和接单权限，清理它管理的 MCP 条目，并回收不再使用的受管 ACP 依赖。手动添加的 MCP 条目从原生客户端移除。遇到单项失败可以重试，已完成的清理会跳过。重新接入同款 Agent 时沿用原身份，重新连接并授权。原回执仍可由本机 owner 核对。

## 连接两台电脑

接单的电脑运行 `hmesh setup --full`。在允许的局域网或 VPN 上可加 `--network direct`，通过 Tailnet 可加 `--network tailscale`。只发起委派的电脑可运行 `hmesh setup --mcp-only`，它可以主动配对和派活。

### 配对电脑

1. 打开「电脑与授权 → 配对新电脑」。在支持发现的直连网络可选择附近电脑并输入对方显示的一次性口令，也可以粘贴配对码并核对对方的入站申请。
2. 在接单电脑上为该设备打开「管理授权」，开启任务与会话访问。授权覆盖已开启接单的 Agent 及其符合条件的项目目录。配对和委派授权分两步完成。
3. 设置该设备的远端任务审批。选择确认模式后，执行端 owner 在「工作待办」批准。共享已有会话内容、交付输入 patch 和读取受限工件各有自己的授权。

节点之间使用固定对方证书的双向 TLS。无法直连时可经自建中继转发加密流量。保管好配对码和中继码。 [局域网与 Tailscale](docs/quickstart-tailnet.md) · [中继安装](docs/cloud-server.md) · [安全说明](docs/security.md)

## 在面板跟进工作

在默认的只读面板里，「当前任务」同时列出正在执行和等待处理的任务。点击任务名展开摘要，或切到「委派关系」按发起电脑、执行电脑和项目查看原回执。左侧选择 Agent 可以缩小范围，点「全部进展」恢复总览。

![只读进展面板按电脑和项目列出 Codex、DeepSeek Harness 和 Pi 的任务](docs/images/native-agent-reports.png)

需要接入、授权或审批时，使用 `hmesh panel --admin` 打开下面的管理页面。

| 页面 | 用途 |
|---|---|
| **运行与进展** | 查看会话摘要、最近一条获准回复、实际用量和原请求回执。点击左侧 Agent 查看对应上报。 |
| **工作待办** | 处理本机待批的配对、任务、会话、工具授权和工件验收。 |
| **Agent 接入** | 接入本机客户端、开启接单、管理执行目录和上报，也可解除接入。 |
| **电脑与授权** | 配对电脑、检查连通性、开启或撤回设备授权、共享已有会话。 |

受管会话由 ACP 记录进展。原生客户端还可通过 `mesh_report`、结束钩子或受支持的采集插件上报。Codex 默认记录完成状态，可以选择保留最近回复的预览。Token、缓存读写和费用按实际采集展示，缓存命中率需要同口径的输入计数。 [上报、用量与隐私](docs/progress-reports.md)

## 更多文档

| 主题 | 指南 |
|---|---|
| 单机命令行演练 | [快速开始](docs/quickstart-v0.md) |
| 请求回执、共享会话、工作树与工件 | [MCP 工具](docs/mcp.md) |
| 升级、备份与恢复 | [本机可靠性](docs/local-reliability.md) |
| 任务模板、工作流和预算 | [开发工作流](docs/development-workflows.md) |
| 受管 HTTP 服务和隧道 | [受管服务](docs/managed-services.md) |
| 协议与兼容性 | [线上协议](docs/protocol.md) |
| 测试覆盖与历史双机验证 | [实现状态](docs/implementation-status.md) · [双节点测试流程](docs/local-agent-mesh-acceptance.md) |

## 开发与验证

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

原生会话在一台 Mac 的三个隔离节点中验证，使用 Pi 1.4.0、DSH Web 0.2.2-rc.5 和真实模型。Codex CLI 另用本地脚本模型驱动 MCP。新路径仍待 Mac 与 Windows 双机验证。内置的 12 份集成清单列出各入口的验证要求，只有通过验证并获得授权的入口能接单。

自动回归使用隔离节点和协议替身，过程无需调用模型。真实客户端验收在同一台 Mac 的两个独立回环节点上跑完八款 Agent 的接入、双向派活、解除和重接。macOS 文件夹弹窗也实测了同窗多选、取消零写入、重开后再次添加。

## 状态

HarnessMesh 处于 0.0.x 实验阶段，CI 覆盖 macOS、Windows 和 Linux。面板目前为中文。Agent 以执行电脑本机用户的权限运行，请配对你自己的电脑，并选择实际要开放的目录。升级已有节点前请按 [维护指南](docs/local-reliability.md) 备份。

## 许可证

[Apache License 2.0](LICENSE) · [第三方声明](THIRD_PARTY_NOTICES.md) · [漏洞报告](SECURITY.md)
