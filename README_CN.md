<h1 align="center"><img src="web/panel/brand.svg" width="32" height="32" alt="" align="absmiddle"> HarnessMesh</h1>

[English](README.md) | **简体中文**

> **早期实验阶段（0.0.x）。** 主要在 Mac 真机上测过，Linux 和 Windows 只测了一部分。请只配对你自己的电脑；详见[状态](#状态)和 [SECURITY.md](SECURITY.md)。

HarnessMesh 让你自己的电脑上的编程 Agent 互相派活。发起端在原生客户端通过 MCP 发现获准的 Agent、委派任务、续接会话并找回原结果。执行端通过 [ACP](https://agentclientprotocol.com) 运行 Agent。本机面板负责接入、授权、审批和进展。

![HarnessMesh 接入页显示两个独立的 Pi 配置档](docs/images/native-profile-onboarding.png)

## 能做什么

- **接入 Agent。** 从「Agent 接入」配置 MCP，重新载入原生客户端完成连接登记。接单端在同一面板检查 ACP、验证运行，并按来源和项目授权。
- **在原生客户端派活。** 用 `mesh_send` 给已获准的 Agent 派活，用 `mesh_wait` 按原请求等待结果。可以在指定项目新建，也可以续接已授权的会话。
- **从面板核对进展。** 在侧栏「电脑与 Agent」选择实例，查看它的上报。「运行与进展」显示会话摘要、实测用量与原回执，「工作待办」集中处理审批。
- **控制谁能调用。** 配对后可以分别设置可发现和可使用的范围，并选择自动接单或本机确认。解除接入后旧凭据失效，本机 owner 仍可核对历史回执。
- **交接固定版本和工件。** 把选中的未提交 Git 改动发到独立工作树，核对实际运行版本，再按原请求找回封存工件。
- **沿用现有网络。** 支持局域网、Tailscale，也可在无法直连时使用中继。模型凭据保留在执行电脑。

## 界面

**按电脑和 Agent 查看上报。** 下图来自同一台 Mac 上的两个回环节点，使用真实 Pi 与 DeepSeek Harness。

![DSH 在进展页上报测试缺少输入文件](docs/images/native-agent-reports.png)

**用配对码连接。** 在 studio 打开「配对新电脑 → 其他配对方式 → 粘贴对方的码」，粘贴 laptop 的配对码。studio 会显示六位校验码，在 laptop 的配对申请中输入它并点「批准」，两台电脑即完成配对。

| 1. 发出申请 | 2. 在另一台电脑上批准 |
|---|---|
| ![显示校验码的配对弹窗](docs/images/pair-sent.png) | ![填好校验码的配对申请](docs/images/pair-approve.png) |

**附近的电脑。** 直连网络里，laptop 打开「配对新电脑」时会显示一个 6 位口令；studio 的同一个弹窗在「附近的电脑」里列出 laptop，输入口令就配好了，谁都不用再批准。

| 1. laptop 显示口令 | 2. studio 选中 laptop，输入口令 |
|---|---|
| ![laptop 的配对弹窗显示 6 位口令](docs/images/nearby-passcode.png) | ![studio 的配对弹窗在附近的电脑里列出 laptop，填好口令](docs/images/nearby-join.png) |

**已配对的电脑。** laptop 的卡片显示地址、连接状态和可见 Agent 数量。在 studio 可以点「查看远端 Agent」，也可以将 laptop 发到本机的请求设为「本机确认」。

![laptop 处于已信任、在线状态，卡片显示请求模式和「查看远端 Agent」入口](docs/images/paired.png)

## 原理

```mermaid
flowchart LR
  subgraph A["你的电脑"]
    panel["浏览器里的面板<br/>只监听 127.0.0.1"] --> d1["hmesh daemon"]
    d1 <-->|ACP| a1["OpenCode · Claude Code<br/>Codex · Pi · DSH · Hermes"]
    a1 -.->|"MCP：mesh_send"| d1
  end
  subgraph B["配对的电脑"]
    d2["hmesh daemon"] <-->|ACP| a2["它的 Agent"]
  end
  d1 <==>|"mTLS：局域网 · Tailscale"| d2
  d1 -.->|"连不到时"| relay["你自己服务器上的<br/>hmesh relay"]
  relay -.-> d2
```

- 每台电脑运行一个 **daemon**（`hmesh daemon start`），由它启动你登记的 Agent，并把会话、任务和事件存在本机的 SQLite 数据库里。
- **只装 MCP** 的电脑也跑 daemon，但只监听 127.0.0.1：它的 Agent 往外调用，没有任何东西能调用进来。
- **面板**（`hmesh panel`）只监听 127.0.0.1，用终端里打印的私有链接打开。本机 owner 凭据只留在 CLI 进程里。
- 电脑之间都用 TLS 1.3 双向认证，两边固定对方的证书指纹，不需要 SSH，也不需要云服务。怎么找到对方见下表。

| 怎么连 | 什么时候用 | 说明 |
|---|---|---|
| 局域网直连 | 在同一个网络里 | 在所有网卡上监听，只对你认过的网络开门；从没认过的网络进来的连接在 TLS 之前就断开 |
| Tailscale | 电脑分散在各地 | 可以和局域网同时用；只有 Tailscale 自己确认的地址才算 Tailnet |
| 主机名 | 局域网地址常变 | 配对的电脑互相告诉主机名（默认 `本机名.local`）。macOS 自带解析，Linux 要装 Avahi 和 nss-mdns，Windows 还没测过 |
| 在局域网里认出来 | 地址变了，名字也解析不了 | 接受连入的电脑在认过的网络上广播一个只有配对的电脑算得出的标记（`_hmesh-find._tcp`，每 10 分钟换一个，不带电脑名和指纹） |
| 中继 | 两边都在 NAT 后面，或者 Wi-Fi 开了客户端隔离 | 在你自己的服务器上运行 `hmesh relay serve`，它只转发两台电脑之间的 TLS，看不到内容 |
| 手动地址 | 以上都不行 | `hmesh peers address`，或者面板卡片上的「改地址」 |

调用配对的电脑时，按上次连上的那条、名片地址、手动地址、对方告诉的地址依次试，哪条通走哪条。只有请求还没发出去时才换下一条，同一个写请求不会执行两次。直连网络里，打开了配对的电脑还会用 mDNS（`_hmesh._tcp`）让附近的电脑看到它。

## 开始使用

需要：

- [Rust](https://rustup.rs) 1.90 或更新。
- 连接多台电脑：用 [Tailscale](https://tailscale.com)，或者它们本来就连得通的网络（局域网、ZeroTier、WireGuard），或者一台两边都连得到的服务器（见 [docs/cloud-server.md](docs/cloud-server.md)）。
- 完整安装时：至少一个你自己装好并登录过的 ACP Agent。

### 每台电脑选一种装法

每台电脑跑的都是同一个 `hmesh` 程序，有两种装法：

| | 只装 MCP（`--mcp-only`） | 完整安装（`--full`） |
|---|---|---|
| 这台电脑上的 Agent（Claude Code、Codex 等）调用别的电脑上的 Agent | ✓ | ✓ |
| 把这台电脑的 Agent 共享给配对的电脑 | — | ✓ |
| 别的电脑能连进来 | 不能 | 能：局域网、Tailscale 或中继 |
| 需要本机装 ACP Agent | 不需要 | 需要 |

只负责派活的笔记本用「只装 MCP」，真正干活的机器用「完整安装」。

```sh
git clone https://github.com/jackie-cqz/HarnessMesh.git
cd HarnessMesh
cargo build --release --locked -p hmesh-cli
./target/release/hmesh setup --mcp-only     # 或者 --full
```

`hmesh setup` 会找出别的电脑怎么连到这台（它的 Tailscale IP，或者用 `--network direct` 时本机的某个地址），在 `~/.harnessmesh` 创建节点并启动 daemon；`--full` 还会登记本机已装的每个 ACP Agent。改动 HarnessMesh 以外的东西之前，它会先问你：

- 要不要开机自动启动 daemon（macOS 和 Windows）；
- 要不要把 MCP 服务器加到 Claude Code（`claude mcp add -s user harnessmesh`）和 Codex（`~/.codex/config.toml`）。

`--connect claude,codex` 或 `--connect none` 预先回答第二个问题，`--startup` 或 `--no-startup` 回答第一个。没人可问时（没有终端，或者用了 `--json`），没预先回答的一律当作不要。重复运行不会改动已经装好的部分。以后把一台电脑从 `--mcp-only` 换成 `--full`，或者换一种网络，它的身份和已有的配对都保留。

**不用 Tailscale。** 在同一个网络里的电脑可以直连：`hmesh setup --full --network direct`。

- 它在所有网卡上监听，但只对你认过的网络开门。setup 列出本机所在的网络让你选（有默认路由的那个排在前面）；`--listen 192.168.1.20` 认这个地址所在的网络，`--trust 10.0.0.0/24` 再认一个；Tailscale 在运行时，经你同意也认你的 Tailnet（`--with-tailscale` 预先回答）。没人可问时，只认这些参数写明的。
- 网络按网段加路由器的硬件地址来认。读不到硬件地址时只按网段认，setup、`hmesh networks` 和面板都会注明：同网段的别的网络也会被当成认过。
- 默认只接受私有网段的连接，要放行别的网段就用 `--allow-from`。
- 局域网地址变了，配对的电脑几秒内就知道，不用重跑 setup。到了没认过的网络，用 `hmesh networks trust <子网>` 或面板里的「信任这个网络」认下它；`hmesh networks list` 看现在认了哪些。
- 只有在你打开这台电脑的「配对新电脑」（或者运行 `hmesh pair show`）之后的 10 分钟内，它才接受配对申请。

只装 MCP 的电脑完全不需要 Tailscale：setup 找不到它时，就用本机自己的网络。

`hmesh agent detect` 会列出可用的 ACP 命令。可直接使用已装好的命令，也可以在执行端的面板中安装推荐版本的 Codex、Claude Code、Pi 或 DeepSeek Harness 适配器。Pi 的适配器需要先装好 Pi 本体；DeepSeek Harness 需要 Node.js 24.9+，默认的 `node` 版本不够时，面板会改用本机找到的更新版本。

| Agent | HarnessMesh 找的命令 | 安装 |
|---|---|---|
| OpenCode | `opencode`（以 `opencode acp` 启动） | [opencode.ai](https://opencode.ai) |
| Claude Code | `claude-agent-acp` | `npm install -g @agentclientprotocol/claude-agent-acp` |
| Codex | `codex-acp` | `npm install -g @agentclientprotocol/codex-acp` |
| Pi | `pi-acp` | `npm install -g pi-acp` |
| DeepSeek Harness | `dsh --profile acp` | `npm install -g @deepseek-ai/dsh@0.2.2-rc.5` (Node.js 24.9+) |
| Hermes Agent | `hermes acp`（Windows 使用 `hermes.exe acp`） | [官方安装指南（macOS、Linux、原生 Windows）](https://hermes-agent.nousresearch.com/docs/getting-started/installation) |
| Kimi Code CLI | `kimi acp` | [Kimi Code CLI 安装指南](https://www.kimi.com/code/docs/kimi-code-cli/guides/getting-started.html) |
| MiniMax Code | `mcode acp` | [MiniMax Code 安装指南](https://github.com/MiniMax-AI/minimax-code#quick-start) |
| 其他 ACP Agent | 你填写的命令和参数 | — |

在运行 Hermes 的电脑上，用 `hermes model` 配置服务商和模型，再运行 `hermes acp --check`，检查通过后即可登记 Agent。如果提示缺少 ACP 依赖，按官方指南为当前安装补上 `acp` 扩展依赖。[Hermes ACP 指南](https://hermes-agent.nousresearch.com/docs/user-guide/features/acp)

### 配对电脑

打开面板（`hmesh panel`），进入「配对节点」→「配对新电脑」：

1. 如果两台电脑的弹窗显示「附近的电脑」，先各自展开「其他配对方式」。在完整安装的电脑 B 上，选择「本机配对码」并复制。直连网络里，弹窗还会显示 B 的配对窗口还剩多久。
2. 在电脑 A 的同一个弹窗里粘贴，发出申请。A 会显示一个校验码。
3. 在 B 上输入校验码，批准。A 会自己完成配对。

**直连网络里，附近的电脑会列出来。** B 打开「配对新电脑」时会显示一个 6 位口令，A 的同一个弹窗里「附近的电脑」会列出 B。选中 B、输入它的口令，两台电脑就配好了，谁都不用再批准。一个口令只能试 3 次，用一次就作废；错满 3 次口令作废，配对码照样能用。访客 Wi-Fi 和一些路由器会挡住这种查找，另一个网段的电脑也听不到：在「其他配对方式 → 按地址配对」里填它的 IP 或主机名和同一个口令（不带端口就用 39880），或者照旧用上面的配对码。命令行：先 `hmesh pair nearby`，再 `hmesh pair join <地址>`，它会让你输入口令。

**经中继。** 两台电脑完全连不到对方时（都在 NAT 后面，或者公司 Wi-Fi 开了客户端隔离），在一台两边都连得到的服务器上运行中继：

1. 服务器上：`hmesh relay serve --listen 0.0.0.0:7443 --dir ~/hmesh-relay --public-address <公网 IP>:7443`，它打印一行中继码（`hmesh relay show --dir ~/hmesh-relay` 再打印一次）。
2. 要被找到的电脑上：运行 `hmesh relay use`，在提示时粘贴中继码，令牌就不会留在 shell 历史里。它会一直连着中继，在没认过的网络上也一样；配对的电脑随地址列表拿到这个中继。
3. 第一次配对：那台电脑的 `hmesh pair show` 会多打印一行中继配对码（`hmesh-relay://…`），面板和 `hmesh pair request --code`（在提示时粘贴）都像普通配对码一样接受它。

中继能看到哪两台电脑在通话、什么时候、多少流量，看不到内容，也冒充不了任何一台。中继后面的电脑只接和它配对了的电脑，别的电脑只在它打开配对时才接。中继码别外传：拿到它的人就能用这台中继；撤销一台拿过中继码的电脑后，用 `hmesh relay show --rotate-token` 给中继换一个新令牌。目前只在一台电脑上模拟过，还没在真实服务器上跑过。在云服务器上怎么跑、连接有哪些上限，见 [docs/cloud-server.md](docs/cloud-server.md) 和 [docs/security.md](docs/security.md)。

只装 MCP 的电脑不接受任何连入，所以配对总是从它发起，它就是电脑 A。两台只装 MCP 的电脑之间不能配对。防火墙说明和对应的命令行（`hmesh pair show`、`hmesh pair request --code`、`hmesh pair approve`）见 [Tailscale 指南](docs/quickstart-tailnet.md)。

### 在一台电脑上试用

不需要 Tailscale：

```sh
./target/release/hmesh agent detect
./target/release/hmesh panel --start-daemon
```

1. 打开面板打印出来的链接，在「Agent 接入」点「接入 Agent」并选择产品。
2. 展开「发起委派」，确认 MCP 接入并重新载入原生客户端。接入同一产品的另一套配置时，用同一配置目录启动 Daemon 和原生客户端，再从这里接入。Pi 用 `PI_CODING_AGENT_DIR` 选择目录。
3. 在执行端展开「接收委派」，选择项目、检查 ACP、显式完成运行验证，再开放指定来源。从原生客户端用 `mesh_list_agents` 查找目标并用 `mesh_send` 派活，在「运行与进展」查看结果。

接入检查和握手不会调用模型。运行验证和实际委派会使用所选模型。用 `--data-dir /absolute/path` 可以启动独立节点。

在开发 HarnessMesh 本身？`node scripts/start-tailnet.mjs --name studio`（需要 Node.js 20 或更新）会编译当前仓库，并在前台跑一个完整节点，见 [Tailscale 指南](docs/quickstart-tailnet.md)。

### 让你自己的 Agent 也能调用

支持的客户端可从面板或 `hmesh agent connect-mcp <产品>` 预览 MCP 接入。每个新入口绑定独立配置档，单独设置委派范围。当前原生客户端配置与此前登记的同产品配置各自识别。详见 [MCP 接入、发现与授权](docs/mcp.md)。

## 安全要点

- **配对就是信任边界。** 只有配对的电脑能看到你的 Agent；没配对或已撤销的电脑既看不到，也调用不了。
- **批准一次，两边都核验。** 发起配对的电脑要等对方 owner 批准、并且对方接受了自己的证书，才信任对方。
- **证书固定。** 每个连接都用 TLS 1.3 并固定证书；匿名接口只用于配对握手。
- **owner 操作只在本机。** owner 接口和面板只监听本机回环地址。
- **只装 MCP 的电脑什么都不放进来。** 它只监听本机回环地址，拒绝别的电脑发来的所有请求，包括配对申请。
- **直连网络按需开放配对。** 用自己的局域网或 VPN 的电脑，只接受允许网段的连接，并且只在你打开「配对新电脑」后的 10 分钟内回应配对申请，也只在这段时间里让附近的电脑看到它。网络上听到的名字证明不了什么，确认身份靠它屏幕上的一次性口令：口令用 SPAKE2 核对，猜错一次拿不到任何能离线试的东西。
- **只对认过的网络开门。** 监听所有网卡的电脑，从没认过的网络进来的连接在 TLS 之前就断开；网络不再被认时，已经开着的连接也会被关掉。运营商和酒店的 Wi-Fi 也会发 100.64 开头的地址，只有 Tailscale 自己确认的才算 Tailnet。
- **找回标记不暴露身份。** 广播的标记只有配对的电脑算得出，每 10 分钟换一个，不带电脑名和指纹；撤销配对会换掉背后的密钥。
- **中继看不到内容。** 经中继的连接里仍是两台电脑之间的 TLS，中继只转发字节；中继码和令牌不进日志，交给电脑时从标准输入读。
- **按电脑设访问模式。** 每台配对电脑可以是 `auto`（它开的会话直接开始）或 `confirm`（先由你批准）：`hmesh peers access <peer> confirm`。
- **key 不离开本机。** 模型 key 不会离开 Agent 所在的电脑，保存后不再显示；HarnessMesh 不读 Agent 自己的凭据文件。

**限制。** Agent 以你的用户身份运行。允许它执行 shell 命令后，它能做你在这台电脑上能做的任何事，包括以 owner 身份使用 HarnessMesh。6 位校验码防的是批准错申请，挡不住同一网络（Tailnet 或局域网）里有备而来的攻击者；要紧的时候，用 `hmesh pair approve --expect-fingerprint` 核对完整指纹。详见 [安全说明](docs/security.md)。

## 文档

| 主题 | 文档 |
|---|---|
| 面板逐页说明 | [docs/local-panel.md](docs/local-panel.md) |
| Agent 互相调用（MCP 工具、限制、手动接入） | [docs/mcp.md](docs/mcp.md) |
| 两台电脑经 Tailscale 或局域网直连 | [docs/quickstart-tailnet.md](docs/quickstart-tailnet.md) |
| 两台电脑都在 NAT 后面：经一台云服务器连 | [docs/cloud-server.md](docs/cloud-server.md) |
| 单机命令行演练 | [docs/quickstart-v0.md](docs/quickstart-v0.md) |
| 安全模型 | [docs/security.md](docs/security.md) |
| 任务、模板、工作流、用量和预算 | [docs/development-workflows.md](docs/development-workflows.md) |
| 备份、升级、工作树和排队 | [docs/local-reliability.md](docs/local-reliability.md) |
| 受管 HTTP 服务和隧道 | [docs/managed-services.md](docs/managed-services.md) |
| 预编译运行包（不需要 Rust） | [docs/runtime-packages.md](docs/runtime-packages.md) |
| 线上协议 | [docs/protocol.md](docs/protocol.md) |
| 同一台 Mac 上的双节点 Agent 验收 | [测试流程](docs/local-agent-mesh-acceptance.md) · [验收报告](docs/evidence/local-agent-mesh-acceptance-2026-12-04.html) |
| 已实现的功能和真机验收记录 | [docs/implementation-status.md](docs/implementation-status.md) |

## 开发

```sh
cargo fmt --all --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
cargo build --locked -p hmesh-cli -p hmesh-fixture
npm ci && npx playwright install chromium
npm run test:panel
npm run test:guided-onboarding
npm run test:progress-panel
```

这些检查都不调用模型，也不读你的 Agent 配置。它们用的是 `test-support/hmesh-fixture`，一个按脚本回复的 ACP Agent，它跑通不算真实 Agent 跑通。真实 Agent 测试需要单独、明确地同意，并使用你自己的凭据。

## 状态

版本 0.0.2。在 macOS 上开发，CI 覆盖 macOS、Windows 和 Linux。面板界面是中文。运行包是未签名的开发版，没有安装器，也不会自动更新。

## 许可证

Apache License 2.0，见 [LICENSE](LICENSE)。来自其他项目的代码和图标的声明见 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)。报告漏洞请看 [SECURITY.md](SECURITY.md)。
