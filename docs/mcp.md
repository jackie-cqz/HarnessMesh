# HarnessMesh MCP：agent 之间互相开会话

`hmesh mcp`（或单独的 `hmesh-mcp` 二进制）是一个本机 stdio MCP 服务器。入口的授权取决于启动配置。

1. **HarnessMesh 受管会话**：Daemon 经 ACP 注入 `hmesh mcp`，并为受管进程发放会话范围的凭据。受管进程加载原生配置中的 `hmesh mcp` 时也使用同一凭据。两条入口只可使用获准的目标和自己的子会话，来源电脑及工作范围由 Daemon 核对。
2. **原生配置档**：使用 `hmesh mcp --profile PROFILE_ID` 连接已绑定的配置档，首次认证连接登记该身份。发起权限由本机 owner 设定，接单端另行授权配对设备。每款受支持的产品在节点上使用一个主身份，会话目录、历史、回执和进展上报沿用该身份。
3. **原有 owner 入口**：未指定配置档且未在受管会话内运行的 `hmesh mcp` 沿用本机 owner 权限。已有手动配置和旧节点仍可使用这一入口。

## 前提

- 最省事的是每台电脑跑一次 `hmesh setup`：只想让本机 agent 调用别的电脑，用 `--mcp-only`；还要把本机 agent 共享出去，用 `--full`（见下面「用 hmesh setup 安装」）。手动装就是 `hmesh init` + `hmesh daemon start`。
- 跨机使用时，先用 `hmesh pair show` 和 `hmesh pair request --code` 配对。接收端核对完整指纹并批准，再为设备开启任务与会话授权。只装 MCP 的电脑主动发起配对。见[配对与授权](local-panel.md#电脑与授权)。
- 完整安装的电脑用 `hmesh agent detect` 看本机装了哪些 ACP agent（`opencode`、`claude-agent-acp`、`codex-acp`、`pi-acp`、`dsh`），再 `hmesh agent register` 登记（`hmesh setup --full` 会替你登记）。登记只做一次 ACP `initialize` 握手，不调用模型。Codex 与 Claude Code 缺少 ACP 适配器时，可用 `hmesh agent install codex` 或 `hmesh agent install claude-code` 安装推荐版本。

## 用 hmesh setup 安装

```bash
hmesh setup --mcp-only        # 只装 MCP：本机 agent 调用别的电脑，不接受连入
hmesh setup --full            # 完整安装：登记本机 Agent，可按项目授权给配对电脑
```

| | 只装 MCP | 完整安装 |
|---|---|---|
| 节点配置 | `expose_to_tailnet = false`，只监听 `127.0.0.1`；`network` 是 `tailscale`（并记下 `tailnet_address`）或 `direct` | `expose_to_tailnet = true`，监听本机 Tailnet IP，或直连网络里的所有网卡（`listen_address = "::"`，只对 `trusted_networks` 里认过的网络开门） |
| 需要 Tailscale 吗 | 不需要：找不到 Tailscale 时就用本机自己的网络往外连 | 用 Tailscale 时需要；`--network direct` 时不需要 |
| 别的电脑发来的请求（含配对申请、`hello`） | 一律拒绝（`PERMISSION_DENIED`） | 按配对和访问模式处理 |
| 本机 ACP agent | 不需要，也不登记 | 登记已装的每个 |

- 节点建在 `~/.harnessmesh`（`--data-dir` 可改）。对端只认证书指纹，不认地址，所以以后从只装 MCP 换成完整安装、换网络（再跑一次 `hmesh setup`），指纹和已有配对都不变。直连网络监听所有网卡的电脑换了局域网地址不用重跑 setup。
- 网络：`--network tailscale`（装了 Tailscale 时默认就是它），或 `--network direct`：用电脑本来就在的网络，比如局域网、ZeroTier、WireGuard。直连的完整安装监听所有网卡，但只对认过的网络开门：新装时交互地列出本机所在的网络让你选（有默认路由的那个排在前面、是默认选项）；`--listen 192.168.1.20` 表示认这个地址所在的网络，`--trust 10.0.0.0/24` 再认一个子网（可重复）；Tailscale 在运行时会问是否也接受 Tailnet 里的电脑（默认是），`--with-tailscale` / `--without-tailscale` 预先回答。没人可问时什么网络都不认，也不开 Tailscale，只认这几个参数写明的。读不到网关硬件地址的网络只按网段认，setup 和 `hmesh networks`都会注明。重跑 setup 遇到以前只监听一个地址的配置，会迁移成监听所有网卡、认那个地址所在的网络。默认只接受私有网段的连接，`--allow-from 192.168.1.0/24` 可以收得更紧，用公网地址时必须写明。之后换了网络或者局域网地址变了，都不用重跑 setup：地址变了会自动更新并告诉配对的电脑；到了没认过的网络，别的电脑连不进来，用 `hmesh networks list` 看、`hmesh networks trust <子网>` 认（`hmesh networks forget <子网>` 取消）。Windows 防火墙问的时候只勾「专用网络」。直连网络里，只有打开面板「配对新电脑」或运行 `hmesh pair show` 之后的 10 分钟内，这台电脑才回应配对申请。安全细节见 [安全说明](security.md)。
- 改 HarnessMesh 以外的东西之前都会先问：开机自启（macOS、Windows；Linux 给提示），以及把 MCP 服务器加到 Claude Code（`claude mcp add -s user harnessmesh -- <hmesh> mcp`）和 Codex（在 `config.toml` 末尾追加 `[mcp_servers.harnessmesh]`，`tool_timeout_sec = 660`）。已经有 `harnessmesh` 这一项的客户端不再改动。
- 没有终端可问时（例如 `--json`），没预先回答的一律当作不要：不带 `--connect` 就一个客户端都不碰，不带 `--startup` 就不加开机自启，直连的完整安装不带 `--listen` / `--trust` 就不认任何网络，不带 `--with-tailscale` 就不接受 Tailnet 里的电脑。`--connect claude,codex` 或 `--connect none`、`--startup` 或 `--no-startup` 预先回答。客户端配置里写的是节点目录的绝对路径；Codex 的 `config.toml` 是符号链接时，写的是它指向的文件，链接保留。`--name`、`--port`、`--tailnet-address`、`--network`、`--listen`、`--trust`、`--with-tailscale`、`--allow-from`、`--project`、`--agents` 见 `hmesh setup --help`。
- setup 会在节点目录写 `setup.json`。启用按需启动时，`hmesh mcp` 每次先向 daemon 确认它在运行（被强杀或崩溃时留下的 `daemon.json` 不算），没在运行就自己在后台把它启动起来（最多等 15 秒；起不来时工具返回 daemon 日志里的原因）。daemon 收到 SIGTERM 也会正常退出、清理 `daemon.json`。绑定到会话的服务器（`--session`）不会这样做。手动 `init` 的节点默认不启用此选项。用 `hmesh startup on-demand enable` 或 `disable` 更改设置，重跑 setup 保留原选择。
- 名片和地址同步：每个 daemon 启动时把自己的名片（地址、端口、是否只装 MCP）发给每台已配对的电脑，没送达就每 5 分钟重试，所以换装法、换端口后对方会更新。监听所有网卡的电脑在认过的网络上的地址变了，几秒内就把新名片和地址列表推给配对的电脑。只装 MCP 的电脑不接受连入，收不到别人的新名片，但它在启动、配对完成时和此后每 5 分钟向每台配对的电脑拉一次地址列表：名片地址，加上对方的主机名（默认 `本机名.local`，可以在 `node.toml` 的 `node.host_names` 里改成公司内网的域名，`[]` 表示不用）。所以对方的局域网 IP 变了，只要主机名还解析得出来，就照样连得上（`.local` 靠 mDNS 解析：macOS 自带，Linux 要装 Avahi 和 nss-mdns，Windows 还没测过）；连上的那个地址会记下来，下次先试。直连网络的电脑还有第二条路：配对后对方把一把「找回密钥」交给它，接受连入的电脑一直在认过的局域网上广播一个每 10 分钟换一次的标记（`_hmesh-find._tcp`，不带电脑名和指纹），所有已知地址都连不上时，它在局域网里听 1.5 秒（只在认过的局域网所在的网卡上听；只装 MCP 的电脑没有认过的网络，在默认路由所在的那张网卡上听），听到对方的标记就连过去（照样核对证书指纹），并记下那个地址；同一台 30 秒内最多找一次。撤销任何一台配对时换一把新密钥，几秒内推给其余能叫到的配对电脑；被撤销的那台拿不到新密钥，认不出新标记。两台电脑完全连不到对方时（都在 NAT 后面），可以经自己的中继：服务器上 `hmesh relay serve`，要被找到的电脑 `hmesh relay use`（粘贴中继码），配对的电脑随地址列表拿到中继地址，经它连过去（中继只转发内层 TLS，看不到内容）；第一次配对用 `hmesh pair show` 打印的中继配对码。都连不上时可以手动加地址：`hmesh peers address <电脑名或ID> 192.168.1.30:38880`（可以写多个，`--clear` 清除），手动地址只存在本机。配对码仍然只带 IP。

## 查看本机接入状态

Daemon 启动时载入之前的清单和配置档。用 `hmesh agent inventory` 查看上次结果，或用 `hmesh agent scan` 主动检查产品命令、当前用户配置中的 MCP 入口和 ACP 握手。Pi、DSH、OpenCode、Claude Code 和 Codex 会显示用户配置指向本节点、其他节点、停用或无法确认等状态。已配置的客户端仍需在其原生界面中载入该配置。扫描不读取或显示 Key，不启动模型请求。

在允许接单的节点，MCP 指向本机、ACP 握手成功且有执行目录时，新 Agent 可登记为仅本机使用。默认查找节点目录内已有的 `project`，也可用 `hmesh agent scan --project <绝对路径>` 指定自动登记的新 Agent 所用目录。旧记录无法唯一匹配时，用 `hmesh agent bind-profile <配置档 ID> <Agent ID>` 确认绑定。重扫保留已有执行配置与授权，也会保留停用和退役状态。 [CLI 接入](local-panel.md#接入本机-agent)

实际连接的原生配置档可以沿用同一身份登记 ACP。升级前已有的 MCP 和 ACP 记录可以保留各自 ID，并从原生配置档关联到原接单 Agent。开启接单会复检选定的 ACP 入口和项目目录，已有受管运行验证依然有效，除非执行配置已变化。

## 手动接入

默认节点目录是 `~/.harnessmesh`；用别的目录时加 `--data-dir 绝对路径`。服务器可以先于 daemon 启动，daemon 没起来时工具返回「先运行 `hmesh daemon start`」，不会让 agent 启动失败（用 `hmesh setup` 装的节点会自己启动 daemon，见上一节）。

### Pi、DSH 和 OpenCode

先启动本机 Daemon。执行 `hmesh --json agent connect-mcp pi` 取得预览，再执行 `hmesh --json agent connect-mcp pi --confirm <预览中的-confirm>`。换成 `dsh` 或 `opencode` 可接入对应客户端。文件已变化时重新预览。同名项已指向其他节点、停用或无法解析时，保留该条目，用户可在原生客户端核对。

Pi 使用当前用户配置档，DSH 使用 `web` 配置档的 Cordis patch，OpenCode 按已安装客户端主版本写入用户配置。新保存的 `harnessmesh` 入口使用独立的配置档 ID，保留同一文件里的现有服务与注释。已存在的 owner 入口继续按其原配置运行。保存后重新打开原生客户端，用 `hmesh native profiles` 核对实际认证连接，再由本机 owner 开启需要的委派范围。 [Pi MCP 文档](https://docs.pi.dev/latest/mcp) · [DSH MCP 文档](https://github.com/deepseek-ai/deepseek-harness/blob/master/packages/mcp/mcp-client/README.md) · [OpenCode MCP 文档](https://opencode.ai/docs/mcp-servers/)

### 配置档授权

用 `hmesh native profiles` 查看配置档的稳定 ID、实际连接状态、首次和最近连接时间。新配置档默认禁止委派。owner 可以用 `hmesh native scope PROFILE local` 开放本机委派，或用 `hmesh native scope PROFILE cross-computer --discoverable` 开放跨电脑委派和名片分享。名片还需要两个配对节点分别执行 `hmesh native discovery PEER_NODE enable`。

执行端 owner 用 `hmesh native receive AGENT enable` 开启配置档限定的接单，再用 `hmesh native receive AGENT enable --source-node NODE --source-profile PROFILE --project PROJECT` 授予具体来源。可加 `--operation task` 或 `--operation session` 限定操作。远端仍须在配对策略中具备对应 Agent 和项目的使用权。启用配置档限定接单后，新来的旧版远程写请求需要改用经过认证的配置档。原有配对、项目授权和回执保留。

在执行端使用 `hmesh native live device PEER_ID enable` 为整台配对设备开启任务与会话访问，覆盖已开启接单的 Agent 自带目录和可用项目。设备级设置优先于旧的逐来源授权；上面的 CLI 命令仍适用于按 Agent 和项目维护的兼容配置。通过配置档调用 `mesh_list_agents` 时，`agents` 按实际授权筛选可用项目，`native_presence` 可查看已交换的名片。

撤回发起授权后，原回执继续可查。跨机回执的 `revocation_delivery` 区分 `pending_delivery` 和 `delivered`。待启动任务需要重新确认原授权。执行端仍等待确认时，回执显示 `execution_wait: waiting_origin_confirmation`。已经开工的执行在收到撤回后按原请求停止。

受管 ACP 的凭据绑定当前轮次。原生配置档发起的受管轮次可以上报工作，或委派给执行电脑上对原来源配置档开放的 Agent 与项目。子轮次保留原发起配置档、授权版本与父轮次，启动前沿原连接复核发起授权。取消或撤权会沿已记录的父子关系传播，已结束的结果保留。 [受管入口验收](proposals/mcp-first-agent-mesh-spec.md#真实-pidsh-与服务重启)

离线备份保留配置档 ID。恢复审查后用 `hmesh native rotate PROFILE` 重发该 ID 的本机凭据，然后重新打开对应原生客户端并核对授予的范围。轮换命令只显示配置档元数据。

### Claude Code 和 Codex

用 `hmesh agent connect-mcp claude-code`、`hmesh agent connect-mcp codex` 预览并确认接入。也可用 `hmesh setup --connect claude,codex`。新写入的入口绑定独立配置档，已存在的入口继续使用原来的权限。

用 `hmesh native create claude-code "Claude Code"` 或 `hmesh native create codex "Codex"` 创建本机配置档。需要沿用已有 Agent ID 时，添加 `--agent-id EXISTING_AGENT`。将返回的 `profile_id` 填入对应入口。

```bash
claude mcp add -s user harnessmesh -- /absolute/path/to/hmesh mcp --profile PROFILE_ID
```

Codex（`~/.codex/config.toml`）：

```toml
[mcp_servers.harnessmesh]
command = "/absolute/path/to/hmesh"
args = ["mcp", "--profile", "PROFILE_ID"]
# Codex 默认单次工具调用 60 秒；mesh_wait 默认只等 45 秒，不改也能用。
tool_timeout_sec = 660
```

### Hermes Agent、Kimi Code CLI 和 MiniMax Code

用 `hmesh native create hermes "Hermes Agent"` 创建原生配置档。Kimi Code CLI 与 MiniMax Code 分别使用 `kimi` 和 `minimax`。将返回的 `profile_id` 填入原生客户端的 stdio MCP 配置，命令使用 HarnessMesh 二进制的绝对路径，参数使用 `--data-dir NODE_DIR mcp --profile PROFILE_ID`。Hermes 在 `mcp_servers` 中配置，Kimi 在原生 `mcp.json` 的 `mcpServers` 中配置，MiniMax 可使用项目的 `.mcp.json`。

客户端连接后再设置委派范围。要接单，可在 `hmesh agent prepare` 时用 `--profile` 指定同一身份。解除时 HarnessMesh 会撤销旧连接凭据并关闭接单，请在原客户端移除手动配置的条目。再次运行 `native create` 可在已完成清理后恢复原身份，使用新凭据重新连接并授权。

### 接入与验证范围

八款产品的 ACP 命令与 MCP 接入方式见 [README 的 Agent 表](../README_CN.md#支持的-agent)。本机验收使用 Mac 上两个独立回环节点，逐款验证原生 MCP、ACP 接单、双向委派、解除和重接。DSH 发起端用真实 headless 客户端加载 Web MCP 配置。物理双机的执行、续接和用量见 [历史验收与规格](proposals/mcp-first-agent-mesh-spec.md#真实-pidsh-与服务重启)。

## 委派给已经打开的原生会话

通过 `hmesh mcp --profile PROFILE_ID` 连接的客户端可以使用 `mesh_live_session`。接单端需先[验证并共享窗口](native-hosts.md)。每次请求都带目标 `node_id`，由接单端检查来源、目录、会话和当前授权。

1. 传 `action=find` 和 `mode=live`，核对返回的项目、标题和会话引用。找不到窗口时先检查接单端，不能改投另一个同名窗口。
2. 传 `action=send`、同一模式、候选的 `session_ref` 和 `selection`、新 UUID 作为 `request_id`，再附上 `message`。排队或待审批时工作还没有完成。
3. 用 `action=get` 和原请求号查收。断线后仍然查原请求。需要停止时用 `action=cancel`，等到终态再确认是否已停止。

后台入口支持 `create`、`default` 和 `resume`，各自用对应模式查找和提交。接收端明确发布后方可使用。仅有 MCP 时主动查收，向原会话自动投递需要额外宿主能力和授权。详见[交付与恢复](live-delivery.md)。

## 会话和上报工具

| 工具 | 参数 | 作用 |
|---|---|---|
| `mesh_list_agents` | 可选 `node` | 列出本机和配对电脑上获准发现的 Agent，返回引用、可用状态、`available_projects` 和获准发现的 `default_project_id`。被注入的服务器将调用者自己标为 `self:true` |
| `mesh_list_sessions` | 可选 `node_id`、`agent_id`、`project_id`、`status`、`limit`、`cursor` | 原生配置档和 owner MCP 可按节点查询获准的会话。省略节点时查本机。返回会话引用、状态和实际授权，用 `next_cursor` 翻页 |
| `mesh_send` | `message`，加 `agent`（开新会话）或 `session_id`（续接）二选一。续接目录中的会话时带 `node_id`。可选 `request_id` 和 `wait_seconds`。新建可选 `project` 或 `expected_default_project` | 原生配置档 MCP 持久保存轮次回执并返回 `request_id` 与 `turn_id`。提前生成并保存 ID，丢响应后可查回原执行。省略两个项目参数时使用执行端当时的默认项目 |
| `mesh_wait` | 用 `request_id` 等固定轮，或用 `session_id` 等当前轮。目录中的会话可带 `node_id`。可选 `wait_seconds`（默认 45，最多 600） | 有阅读权限时返回答复，还没结束时返回 `done:false` |
| `mesh_get_session` | `session_id`，目录中的会话同时带 `node_id`。可选 `after` | 返回会话状态和允许查阅的事件，第三方共享仅包括对话事件。用 `next_after` 翻页 |
| `mesh_cancel` | 用 `request_id` 停止指定轮次，另传 `kind: "task"` 停止指定一次性任务。也可用 `session_id` 停止当前轮次 | 已结束的请求返回原回执。正在执行时返回 `cancelling`，可用 `mesh_wait` 等最终状态 |
| `mesh_close` | `session_id` | 关闭会话并停掉它的 agent 进程 |
| `mesh_report` | `state`（`working` / `waiting` / `blocked` / `done`）、`summary`；可选 `title`、`links` | 告诉 owner 这件事干到哪了。被注入的服务器记在自己的会话上；手动接入的按 MCP 客户端名和启动目录归线。见 [进展上报](progress-reports.md) |

### 选择执行目录或续接会话

| 要做的事 | MCP 调用 |
| --- | --- |
| 在 Agent 的默认目录新建 | 从 `mesh_list_agents` 取 Agent 引用和 `default_project_id`，用 `mesh_send` 传 `agent`、`expected_default_project` 和 `message`。接受执行时的默认目录可省略项目参数 |
| 在指定项目新建 | 从目标 Agent 的 `available_projects` 选项目 ID，用 `mesh_send` 传 `agent`、`project` 和 `message` |
| 续接已有会话 | 用回执中的 `node_id` 和 `session_id` 调用 `mesh_send`，同时传 `message`。原 Agent、项目和上下文随该会话保留 |
| 在某个项目查找已有会话后续接 | 用 `node_id`、`agent_id` 和 `project_id` 调用 `mesh_list_sessions`，从结果中选择可续接的会话，再用它的 `node_id` 和 `session_id` 调用 `mesh_send` |

目录中的历史以 HarnessMesh 会话引用为准。执行端 owner 可以用支持恢复的 ACP 适配器接管本机原生历史，再按项目和会话范围授予续接。适配器能否恢复上下文，以及调用方能否阅读正文，各自取决于适配器能力和当前授权。 [本机已有会话](local-panel.md#项目工作区和历史会话)

### 共享已有会话

执行端 owner 使用 `hmesh project update PROJECT_ID --shared true` 启用目标项目的共享，再将指定配对节点和会话合并到现有策略。下面的示例只共享会话状态和追加权限。`use_context = true` 确认允许对端的新消息在既有上下文中执行。`read_history` 控制会话历史和进展摘要。要单独允许对端按请求 ID 读取自己发起的轮次答复，在 `[[session_shares]]` 中设置 `read_current_result = true`。在同一节设置 `read_usage = true` 可以分享会话已上报的用量。取消授权后，等待批准的远端追加会清除，正在运行的共享轮次会停止，原会话仍归 owner 管理。

```toml
[[session_shares]]
peer = "0207a87a-32ba-41a8-a1ce-d2fbd5274b97"
session = "99a2cd5f-f413-47a3-a668-1d2a34ec915a"
use_context = true

[session_shares.access]
list = true
append = true
```

用 `hmesh policy --file` 应用。现有配对接单方式继续决定自动开始或等待本机批准。共享续接里的工具权限由执行端本机处理。目录权限只覆盖这个会话，关闭或修改原会话配置仍由原有权限控制。

原生配置档还需要该项目的接单来源授权。同机配置档只能看到自己打开的会话。跨机配置档可看到自己打开的会话及执行端明确共享的存量会话，按各自的历史授权读取。

### 恢复对话轮次回执

原生 MCP 发起新会话或续接时，建议先生成并保存 `request_id`。例如 `mesh_send({"request_id":"af03a7c2-aac5-4bcb-8a45-b443bc972072","agent":"windows/reviewer","message":"检查并发测试"})`。原生配置档 MCP 省略此字段时会生成 ID，并随回执返回。如果整次应答丢失，可以用 `mesh_list_requests` 找回已保存的请求。每轮新工作使用新的 `request_id`。

选择目录显示的默认项目时，将 `default_project_id` 传给 `expected_default_project`。如果执行端已经更换默认项目，刷新目录后重新确认，或改用 `project` 指定目录。更改选择时使用新的 `request_id`。执行端 owner 可以通过 `hmesh agent session-default AGENT_UUID --project PROJECT_ID` 更改会话默认目录，或通过 `--reset` 恢复 Agent 登记时的目录。

1. 丢响应后调用 `mesh_get_request`，传原 `request_id`、`kind: "session"` 和可选 `include_result: true`。该调用只观察。`confirmed` 表示已确认执行端记录，且 `turn_id`、结果和事件游标都属于原轮。
2. `executor_unreachable` 时继续保留原 ID。返回的 `last_confirmed` 仅包含执行身份和状态。连接恢复后再次查询。`not_received` 表示执行端未找到请求，且发起端尚未发送或可核对仍是原执行账本，此时可用同一请求和原参数重试。原先确认过但当前记录缺失，或已尝试发送却无法证明账本未变更，返回 `result_unconfirmed`，由 owner 核对执行端数据。
3. 执行端重启中断本轮时返回 `interrupted`。原会话和已保存的事件仍可查阅。上一次成功答复继续与它自己的请求绑定。后续工作须显式提交新请求。旧执行端缺少回执接口时返回升级提示。

任务和会话轮次可以使用同一个 UUID。查询遇到两个请求时，必须传入 `kind: "task"` 或 `kind: "session"`。

恢复后的旧回执与此前确认的结果冲突时，`result_unconfirmed` 会带上已保存的状态以及执行端当前的 `executor_observation`。轮次比较使用修订和终态，任务比较使用状态、attempt 和时间。由执行端 owner 核对实际执行。

用 `mesh_cancel({"request_id":"af03a7c2-aac5-4bcb-8a45-b443bc972072"})` 停止指定轮次。待批准的请求会立即撤回，已经派发的请求先进入 `cancelling`，完成停止后可从原回执读取 `cancelled`。若适配器未响应取消，执行端会结束这轮使用的进程。正在启动的已撤回请求会跳过提示词发送。对已经结束的请求再次调用，返回原回执，其他轮次可以继续执行。断线时返回 `executor_unreachable`，用原请求 ID 查询或重试。

### 丢失请求 ID 后找回委派

原生 owner MCP 可用 `mesh_list_requests({"node_id":"执行电脑的节点 UUID","limit":10})` 查找本机留存的任务和会话轮次。可按 `kind`（`task` 或 `session`）、执行电脑及 `since`（Unix 秒）筛选。默认每页 20 条，最多 50 条，用 `next_cursor` 继续翻页时保留原筛选条件。

列表在本机读取，断线时仍可查看。`reserved` 表示已有本机请求记录但尚无执行端回执，`last_confirmed` 表示最近确认的远端状态，`current_local` 表示在本机账本中查到的当前状态。较旧记录的时间可能未知。用同一条记录的 `kind` 和 `request_id` 调用 `mesh_get_request` 核对执行端，`include_result: true` 可读取当前获准的最终回复。受管会话内的 MCP 不提供 owner 请求目录。列表和回执查询均不会提交工作。

### 新旧节点一起使用

用 `hmesh --json peers capabilities COMPUTER` 读取配对电脑声明的操作能力。旧版可能显示 `legacy`，它仍能处理已有权限下的普通任务和原有会话调用。

新版在发送受保护的操作前检查对应声明。会话发现、持久轮次、精确取消、固定 Git 版本、输入 patch、快照交付和分范围进展各有自己的能力。缺少能力时会提示升级，预检仍保留原请求条件。能力表示对端支持某种调用，具体项目、会话和工件仍由执行端授权。

恢复原任务或会话轮次时，执行端在同一次回执查询中确认它查到的记录和账本。原账本确认未接收后，才可用相同请求重试。旧节点仍能返回已有回执。若旧节点查无记录且无法证明对应账本，或执行端正等待备份恢复核对，回执显示 `result_unconfirmed`。此时先核对原执行及其副作用。

## 按项目和能力发现 Agent

在执行电脑的 Agent 配置 `[project]` 中设置 `logical_ref = "example-app"`。更新已有 Agent 时，用 `hmesh agent update AGENT_ID --config agent.toml` 保存配置，再按本机接单流程重新验证。相同逻辑项目可对应不同电脑上的本地项目 ID。两端通过已有的配对和发现同意交换目录。接单继续检查调用配置档、项目和具体操作的授权。

原生 Agent 用 `mesh_find_candidates` 查询具备相应能力的候选。下面的查询要求执行端已登记配方、持有指定的 Git commit、可用指定 SDK 并能交付封存测试证据。

```json
{
  "operation": "test",
  "project_ref": "example-app",
  "requirements": {
    "os": "windows",
    "git_commit": "0123456789abcdef0123456789abcdef01234567",
    "recipe": { "key": "windows-tests", "revision": 1 },
    "toolchain": { "key": "windows-sdk", "version": "10.0.26100.0" },
    "artifact_kind": "test-evidence"
  }
}
```

执行端可把固定 SDK 探测器写进配方 JSON。`toolchain_probe` 接受 `key`、`version` 和本机 `sdk_root`。Windows SDK 的键为 `windows-sdk`，根目录指向安装好的 Windows Kits 目录，例如 `C:\Program Files (x86)\Windows Kits\10`。Daemon 用固定输入检查资源编译器，并用 `HMESH_WINDOWS_SDK_ROOT`、`HMESH_WINDOWS_SDK_RC`、`HMESH_WINDOWS_SDK_VERSION` 和 `HMESH_WINDOWS_SDK_ARCH` 向本机 runner 提供已验证的 SDK。交付证据记录版本、架构与指纹，探测路径留在执行电脑。

- 固定测试使用候选的 `node_id`、`agent_id`、`project_id`，并把该候选的整个 `selection` 原样放进任务参数 `network.selection`。一起传入匹配的 `test_recipe`、`git_version` 和唯一 `request_id`，先预检再提交。原生 MCP 配置档用这一入口提交已授权的固定测试。交接未提交改动时，按 [Git 交接](#交接未提交的-git-改动) 先确认相同目标与输入摘要。
- 新原生会话用 `operation: "session"`，可选 `requirements.os`。在 `mesh_send` 里使用候选的 `agent_ref` 和 `project_id`，然后按原请求等待。是否能开会话由执行端本机策略决定。
- 提交响应丢失时用 `mesh_get_request` 查询原请求。需要主动恢复时，`mesh_recover_task` 使用已保存的原目标、原参数和原账本观测。此操作有条件地重送原任务，先查询已确认状态再调用。

owner 可用 `hmesh --json agent-network candidates --file query.json` 只读排查目录。原生调用以自己的配置档执行查询，固定测试的选择凭证也绑定同一个配置档。选择凭证有有效期。发出前若凭证过期，可重新查询同一目标并重新预检。

## 动态发现

想知道 Windows 测试机什么时候可用，可以把上面的能力查询保存成 `query.json`，在 Mac 上运行以下命令。用自己的原生配置档替换 `pi`。加 `--once` 可以只看一次。

```sh
hmesh agent-network watch --as pi --file query.json
```

原生 MCP 的 `mesh_watch` 接受相同的查询。比如，下面的参数会订阅能在项目 `example-app` 开会话的执行端。

```json
{
  "action": "subscribe",
  "query": {"operation": "session", "project_ref": "example-app"}
}
```

- 首次返回当前可见目录。此后约每 4 秒复查一次，每条连接只保留一份订阅、一次进行中的查询。节点加入、失联、恢复、重启、Agent 忙闲、授权和能力证据变化时，CLI 输出一行 JSON，MCP 用 `notifications/message` 发送 `notice` 级别的 `harnessmesh.directory` 消息。只变化时间戳、续签凭据或修订号时保持安静。
- 用每次返回的 `nodes` **整体替换**旧视图。私有项目会消失，`unreachable`、`stale`、`unknown` 不提供候选。调用身份失效或目录请求失败时，`unavailable` 清空视图。可见范围只覆盖本机和已配对且互相开放发现的直连节点。目录不转发其他设备的配对关系。
- `{"action":"snapshot","query":…}` 用于单次查询。再次订阅会替换旧条件，`{"action":"unsubscribe"}` 停止刷新。关闭连接后订阅结束，重连时重新订阅。不支持日志通知的客户端可按需调用 `snapshot`。
- 目录观测有效期为 15 秒。持续订阅只推送变化，静默期间要核对最新状态可再取一次快照。通知不携带 `selection`。派活仍通过 `mesh_route` 或重新调用 `mesh_find_candidates`，由执行端复查当前授权、版本和能力。

## 按调用身份诊断

在发起端用同一节点目录执行 `hmesh doctor --as codex`。也可以替换为 `pi`、`dsh` 等客户端名。加上全局选项 `--json` 可读取 `checks`。诊断只读，既不发任务也不调用模型。

- 分开检查本地客户端配置、所指配置档、当前连接、委派范围和执行端目录。目录使用选中主配置档的凭据。有接入记录的客户端仍可能处于离线或禁止委派状态。
- 对照 CLI、Daemon、配置里的 MCP 程序和在线 MCP 报告的构建摘要。不同路径可以对应相同构建，旧连接未报告摘要时给出提示。构建信息仅用于排查问题，授权仍由 Daemon 决定。
- `scope=denied` 表示未开启发起委派，`local` 仅限本机。由本机用户决定是否调整 `native scope`。授权后仍为空时，核对执行端是否开启接单、验证通过、开放项目及配对设备。未探测的电脑不能据此判断为离线。
- 报告不包含配置原文、可执行文件路径、凭据或对话。手动接入的客户端需要在宿主内核对启动命令。使用自定义 HOME 或原生配置目录时，应在相同环境中运行诊断。

## 自动选择执行端

`mesh_watch`、`mesh_route` 和 `mesh_events` 仅提供给原生配置档连接。升级 Daemon 和 MCP 后重新加载客户端。旧 owner 入口和被委派的受管子会话不提供这三个工具。

使用 `mesh_route` 预览一轮新的 ACP 会话。执行端项目须先设置 `logical_ref`。保存以下参数为 `route.json`，也可由本机用户执行 `hmesh --json agent-network route --as codex --file route.json` 做同一预览。

```json
{
  "query": {
    "operation": "session",
    "project_ref": "example-app",
    "requirements": { "os": "windows" }
  },
  "harness": "dsh",
  "message": "检查当前项目的构建配置，列出缺少的依赖。"
}
```

- `query` 使用上节的候选查询格式。固定测试可直接换成上节完整的 `test` 查询。`harness` 可省略。只有本次查询里获准使用且通过检查的目标会参与选择。默认只用空闲执行端，显式传 `allow_queue: true` 才考虑忙碌目标。优先空闲，同等状态优先本机。
- `decision=selected` 返回所选 `target` 和准备好的工具参数。没有匹配时查看 `blocked` 中的原因计数和 `unavailable_nodes`。若为 `choose_target`，让用户从 `choices` 指定一个目标。两种情况均未派发。
- 确认派发后，保留预览的 `request_id`、`target` 和原始参数，再调用 `mesh_route` 并设 `dispatch: true`。也可在明确允许自动派发的场景里自行生成并保存一个新的 UUID，直接指定 `dispatch: true`。CLI 只提供预览。每次派发都重新检查候选，指定目标不可用时不会自动切换。续接已有对话仍用原会话入口。
- 固定测试沿用原预检和本机审批。附带补丁必须先按原请求号、所选目标和文件范围[审阅输入](#交接未提交的-git-改动)，再传入已确认的 `input_patch`。路由器不会自行选择或上传其他文件。
- 已有请求返回 `original_request` 和原回执。收到 `check_original`、超时或丢失响应时，使用 `mesh_get_request` 查原号。不要换号重发。查询现有请求时不会在另一台电脑重新执行。

## 订阅结果通知

向 `mesh_events` 提交以下参数，把请求号换成原回执的 UUID。`kind` 分别为固定任务 `task`、受管会话轮次 `session`、原生窗口请求 `live`。

```json
{"action":"subscribe","kind":"session","request_id":"00000000-0000-4000-8000-000000000001"}
```

Daemon 在后台按原请求查状态。等待审批、等待权限、执行、完成、失败等状态变化会生成事件。断线或证据不确定时显示 `checking`，重连后继续查原请求。每个配置档最多同时跟踪 64 个请求。每个订阅保留最近 32 个状态变化，订阅及通知在创建 30 天后到期。短暂状态可能在两次查询之间结束，完整审计以原回执和执行端记录为准。

订阅的 MCP 连接会收到 `notifications/message`，级别为 `notice`。客户端是否展示由宿主决定。通知只含请求号、节点、状态和事件元数据，不把回复写入聊天，也不唤醒模型。若宿主过滤日志或连接已重启，使用同一配置档调用 `{"action":"list"}` 查未确认的事件。需要下一页时传 `after` 为上一页的 `next_after`。重新订阅可恢复当前连接的推送，按 `event_id` 去重。查看正文时通过 `mesh_get_request` 或 `mesh_live_session` 的 `get` 重新检查权限。

处理完单条通知后传 `{"action":"ack","event_id":"…"}`。发送通知本身不会标为已读。传 `action: "unsubscribe"` 和原来的 `kind`、`request_id` 会删除这项订阅和未读通知，原任务继续执行。发起端撤销对应委派或解除配对时清理相关订阅。

```sh
hmesh events --as codex subscribe session REQUEST_ID
hmesh events --as codex watch
hmesh --json events --as codex list
hmesh events --as codex ack EVENT_ID
hmesh events --as codex unsubscribe session REQUEST_ID
```

## 结构化任务与回执

原生客户端通过本机 owner 接入时，可用任务工具提交需要固定 Git 版本或工件契约的一次性任务。`mesh_list_agents` 提供 `node_id`、`agent_id` 和该 Agent 已登记的 `projects`。选择一个已登记的项目 ID，为本次委派生成并保存一个唯一的 `request_id`。

共享目录被另一个任务或受管会话占用时，`mesh_get_request` 保留原请求和等待状态。`workspace_wait` 提供开始等待时间、目录占用开始时间，以及是否需要执行端 owner 核对原进程。可用原请求取消等待。目录空出时，执行端在启动前重查可用条件。 [工作目录与恢复](local-reliability.md#工作目录隔离与修改审阅)

| 工具 | 参数与行为 |
| --- | --- |
| `mesh_list_test_recipes` | 可选 `node_id`。列出当前调用方获准使用的配方修订、目标 Agent、项目和脚本 SHA-256 |
| `mesh_preflight_task` | 提供 `request_id`、`node_id`、`agent_id`、`project`、`goal`。可附 `git_version`、`expected_artifacts`、`acceptance`、`limits`、`requires_approval`、`test_recipe`。只读检查，返回观察到的版本、检查结果、审批要求和可下载路径 `exportable_artifacts`。旧节点未报告该字段时交付能力未知 |
| `mesh_submit_task` | 使用同一份参数。新任务在发送前重新预检。预检阻塞时返回 `preflight_blocked` 和检查结果。执行端确认原请求已接收时，相同参数返回原任务状态。接收成功后返回任务 ID、状态及已分配的 attempt ID |
| `mesh_recover_task` | 通过 `request_id` 主动恢复已保存的原请求，使用原执行端账本观测。先用 `mesh_get_request` 只读核对当前状态 |
| `mesh_get_request` | 用 `request_id` 只读查询，可用 `kind: "task"` 指定任务。`include_result` 可返回当前确认的终态任务的最终答复。对端暂时不可达时返回 `executor_unreachable` 及最后一次确认的任务状态和时间。执行端缺少已经确认过的任务时返回 `result_unconfirmed`，需要核对原执行 |
| `mesh_verify_task` | 用 `request_id` 核验执行端封存的测试证据或冻结的 JSON 断言，读取快照并记录结果 |
| `mesh_get_artifacts` | 用 `request_id` 读取当前可交付的工件清单。再用清单里的 `artifact_id` 和字节 `offset` 分段读取 `data_base64`，按 `next_offset` 继续。取完后核对 `size_bytes` 和 `sha256` |

对于执行端尚未受理的 Git 输入任务，回执可返回 `input_transfer`。其中 `received_bytes` 是已按本机冻结内容核对的执行端偏移，`size_bytes` 是输入总量。两者相等时，输入已完整收到，任务仍待受理。执行端离线、授权失效、偏移无法核对或旧版本无法报告时，进度为空。读取回执不会上传正文，也不会提交任务。

`git_version` 支持 `current`（完整 `expected_commit`）和 `pinned`（完整 `commit`）。`acceptance` 使用已声明的 `artifact` 和预期 JSON 子集 `expected`。提交、审批和执行依旧由 Daemon 检查配对、版本及工件权限，审批在执行端进行。HarnessMesh 注入受管会话的 MCP 不提供这些 owner 任务工具。 [预检协议](protocol.md#只读预检)

执行端可以在 Agent 配置的 `[project]` 中设置 `required_checkout_paths = ["fixtures/seed.json"]`，列出固定版本任务必须从提交检出的路径。预检检查所选提交中的路径与对象，启动前再检查实际 worktree。支持直接检出的常规文件。缺失 Git 对象、LFS 指针、未检出的子模块和需要外部 checkout filter 的文件分别报错，由执行端 owner 核对后重新预检。固定版本工作区只使用已有本地对象，预检结果只覆盖配置列出的路径。SDK、包管理器依赖和模型登录另行核对。

用 `source_session_id` 可关联在目标节点上由同一发起方创建的会话。会话的执行 Agent 和项目须与任务一致。

### 审批失效后的重新委派

原任务的 `mesh_get_request` 返回 `observation=confirmed` 且含 `approval_stop` 时，表示执行端确认请求在启动前已停止。原回执仍可查。需要重新委派时生成新的 `request_id`，在原目标电脑、Agent 和项目下增加 `replaces_request_id`，值为原请求 ID。保留所需工具、版本和交付契约，Git 输入为新请求重新预览和冻结。先用 `mesh_preflight_task` 检查，确认后以同样参数调用 `mesh_submit_task`，由执行端 owner 重新审批。原回执没有这种证明或显示 `result_unconfirmed` 时，先核对原执行。此能力要求双方支持 `task-approval-replacement-v1`。

批准时会记录 ACP 入口和实际启动程序的文件摘要，JavaScript 入口同时检查可识别的包清单。固定测试配方绑定审阅的检查器和实际 runner。执行文件在原路径被替换时，待执行的任务也需要重新确认。

### 工件取回

跨机下载要求执行端 owner 给原发起电脑授权。将 `[[artifact_exports]]` 合并到执行端现有策略，保留原配对访问设置，再用 `hmesh policy --file` 生效。

```toml
[[artifact_exports]]
peer = "0207a87a-32ba-41a8-a1ce-d2fbd5274b97"
agent = "99a2cd5f-f413-47a3-a668-1d2a34ec915a"
project = "windows-test"
paths = ["out/windows-test.json"]
```

可下载路径须同时在任务的 `expected_artifacts`、执行端 Agent 的 `artifact_paths` 和上述授权内。清单绑定执行尝试，正文按 64 KiB 分段。断线后用同一个工件 ID 和最后确认的偏移继续。撤销授权后，旧工件 ID 无法读取正文。已清理或完成时不可用的工件显示原因。旧任务没有完成快照时无法交付正文。

在发起电脑用原请求 ID 查询清单，再指定当前有权获取的工件 ID 和本机输出文件。

```sh
hmesh --json task artifacts "$REQUEST_ID"
hmesh --json task download "$REQUEST_ID" --artifact-id "$ARTIFACT_ID" --output ./windows-test.json
```

中断后使用同一个请求和工件 ID 重试。CLI 使用节点目录内的私有暂存进度，重新连接时以清单中的执行尝试、字节数和 SHA-256 为准。保存前再检查授权，校验通过后才发布完整文件。目标文件已存在时可另选位置。发现撤权、工件不可用或摘要不匹配时，清理该工件的暂存正文。CLI 输出 `resumed_from`、`verified` 和 `staging_cleared`。

### 核验结论与明细授权

原发起电脑可以对已冻结的 `acceptance` 调用 `mesh_verify_task`。有当前工件导出授权时，结果可包含工件身份、字段断言和固定测试配方的执行证据。固定配方的标准结论随任务回执共享。调用方指定的冻结断言需要该工件的导出授权，或需要执行端 owner 单独批准这一个任务的总体结论。执行端 owner 保有完整核验历史，历史查询和任务事件按查询时的授权裁剪。

只分享总体结论时，先核对任务中冻结的断言，再将具体任务 ID 的授权合并到执行端原策略，用 `hmesh policy --file` 生效。同一工作流的其他任务使用各自的授权。

```toml
[[acceptance_exports]]
peer = "0207a87a-32ba-41a8-a1ce-d2fbd5274b97"
task = "af03a7c2-aac5-4bcb-8a45-b443bc972072"
```

原发起电脑用 `task verify` 临时指定 JSON 断言时，需要执行端对该路径的 `artifact_exports` 授权。执行端核验原任务的完成快照。模板和有界修复会在提交时冻结同一份验收条件，配对节点按能力协商执行该契约。

工作区 diff 单独授权。执行端 owner 可在原策略中为对应电脑、Agent 和项目追加下列条目，再通过 `hmesh policy --file` 生效。未开放 diff 时，发起电脑可以核对执行版本。

```toml
[[grant]]
peer = "0207a87a-32ba-41a8-a1ce-d2fbd5274b97"
agent = "99a2cd5f-f413-47a3-a668-1d2a34ec915a"
project = "windows-test"
actions = ["task.diff"]
```

### 固定测试配方

执行端 owner 在项目目录之外保留审阅过的测试脚本，固定 runner、参数和脚本字节的 SHA-256。使用本机的可信 runner。脚本和薄封装应适合在任务工作树中运行，标准输出只写一个 JSON 对象，例如 `{"tests":{"total":1,"failed":0},"failures":[]}`。用例失败时保留实际测试进程的退出码和失败数。可提供最多 16 个短用例名。标准错误和原始输出不会作为测试证据传输。

```json
{
  "card": {
    "reference": {"recipe_id": "windows-test", "revision": 1},
    "agent_id": "99a2cd5f-f413-47a3-a668-1d2a34ec915a",
    "project_id": "windows-test",
    "checker_sha256": "在执行端替换为已审阅脚本的64位小写十六进制SHA-256"
  },
  "runner": "C:\\Program Files\\nodejs\\node.exe",
  "checker": "C:\\reviewed-checks\\windows-test.mjs",
  "runner_args": [],
  "checker_args": []
}
```

执行端运行 `hmesh --json test-recipe register --file recipe.json`，在目标 Agent 的 `artifact_paths` 加入 `out/hmesh-test-evidence.json`，并为发起节点增加配方授权和该路径的工件导出权。

```toml
[[test_recipe_grants]]
peer = "0207a87a-32ba-41a8-a1ce-d2fbd5274b97"
recipe = { recipe_id = "windows-test", revision = 1 }
```

发起端用 `mesh_list_test_recipes` 按 `node_id` 查到配方。将返回的 `reference` 作为 `test_recipe` 传给预检和提交，同时提供 `git_version` 中的 `pinned` commit。可以附上本次确认的 `input_patch`。MCP 会补上保留的证据路径，并要求执行端本机批准。配方修订逐次增加，注册新修订后重新核对授权和审批。

Daemon 在准备好的独立工作树中调用固定脚本，不启动 ACP 模型进程。退出码为 0 且实际用例数大于 0、失败数为 0 才可能通过。失败、零用例和超时各自保存结构化证据。用原请求调用 `mesh_verify_task` 核对测试结果，或用 `mesh_get_artifacts` 取回 `out/hmesh-test-evidence.json`。证据包含实际基础 commit、输入 patch 摘要、配方修订和 attempt ID。runner 和工作区代码使用执行端的系统用户权限，审阅脚本、依赖和拟执行的版本仍是 owner 的职责。

具有证据读取权时，`mesh_get_request` 的 `test_delivery` 分别显示已观察的进程退出和工件封存状态。`storage_unavailable` 表示在线执行端暂无法保存封存失败记录。`seal_failed` 和 `seal_interrupted` 分别表示已记录封存失败或执行端重启时仍无已提交的封存结果。这几种状态下可以核对原 attempt 和已知退出码，`mesh_verify_task` 返回 `passed: false`。退出码为 0 仍需完整封存证据才可验收。工件正文由 owner 清理后，原清单保留已知字节数和 SHA-256，正文状态为 `purged_by_owner`。摘要不匹配则标记 `snapshot_corrupt`，核验会拒绝该内容。

### 交接未提交的 Git 改动

1. 发起端选中已登记来源 Agent 的 Git 项目，并选定执行端电脑、Agent 和项目。生成一次性的请求 ID。运行 `hmesh workspace input` 预览选中路径相对于源码 HEAD 的改动，包含暂存和未暂存的最终状态。

   ```sh
   hmesh --json workspace input REQUEST_UUID --agent SOURCE_AGENT_UUID \
     --peer TARGET_NODE_UUID --target-agent TARGET_AGENT_UUID --project windows-test \
     --source-project mac-source \
     --path src/example.txt
   ```

   `--source-project` 选择本机控制台已登记的项目 ID，命令返回采用的 `source_project_id` 和 `source_root`。省略时使用来源 Agent 的登记项目。只有 MCP 的配置档要传其已连接登记的 ID，并显式选择 `--source-project`。

2. 审阅返回的目标和 `diff`。保留原参数，加 `--confirm-review REVIEW_ID --confirm-sha256 SHA256` 再执行一次。值取自同一次预览的 `review_id` 和 `input_patch.sha256`。`state=frozen` 表示本机已记录确认并保存精确内容。预览 ID 留在本机，确认前不会发送输入。预览过期或变更输入、来源或目标后需要重新预览。已经确认的请求如需变更，使用新的请求 ID。
3. 执行端 owner 合并下面的策略节选。该配置只允许指定来源交接改动，执行仍要逐项批准。目标提交缺失时，由执行端 owner 从既有可信仓库获取。目标工作目录可停留在自己的提交上。

   ```toml
   [[patch_imports]]
   peer = "0207a87a-32ba-41a8-a1ce-d2fbd5274b97"
   agent = "99a2cd5f-f413-47a3-a668-1d2a34ec915a"
   project = "windows-test"
   ```

4. 调用 `mesh_preflight_task`，传同一个请求 ID、匹配的目标、冻结后的 `input_patch` 对象和 `git_version: {"mode":"pinned","commit":"BASE_COMMIT"}`。若返回 `GIT_INPUT_SOURCE_REVIEW_REQUIRED`，由发起端 owner 完成上一步确认。预检通过后用同一份参数调用 `mesh_submit_task`。冻结输入按 64 KiB 分段传输，完成前没有待批准任务。中断后先用 `mesh_get_request` 核对受理状态，再按同一请求恢复上传或受理。执行端审阅 `hmesh task show REQUEST_UUID` 里的 commit、路径和摘要，再运行 `hmesh task approve REQUEST_UUID`。
5. 查看 `mesh_get_request`，完成后取回约定工件并用 `mesh_verify_task` 核验。交付清单记录实际 commit 和输入 SHA-256。执行端本地保存的完整 diff 包含输入改动，可由执行端 owner 在停止 Daemon 后按输出 diff 的审阅 SHA-256 调用 `hmesh workspace discard-input REQUEST_UUID --sha256 HASH`，清理目录并保留原任务与工件。

每份输入限制为 32 个可移植 ASCII 路径和 4 MiB 的 Git diff。路径须在基础提交中跟踪并对应 UTF-8 普通文件。输入摘要和目标随请求固定。执行端在独立 worktree 核对基础提交、检查并应用 patch，然后在启动 Agent 前验证实际改动。该功能需要两端升级到支持 Git 输入的版本。

### 取回工作区改动

例如，Mac 把未提交的修复交给 Windows 执行，执行端又生成了一份文本修复。两端均需支持 `workspace-return-v1`。执行端须按[工件与 diff 授权](#核验结论与明细授权)在原策略中为发起端、目标 Agent 和项目明确开放 `task.diff`。更新策略时保留原有 `[peers]` 审批规则和其他授权。

1. 重连后用原请求 ID 调用 `mesh_get_request`。固定 commit 的成功任务在有权读取时返回 `execution_version.workspace_output`，包含导入后差异的 SHA-256 和字节数。请求回执不携带正文。测试报告、日志等已声明工件继续按各自的导出授权交付。
2. 在发起电脑以 owner 身份预览。把 `SOURCE_PROJECT_ID` 替换为本地已登记的来源项目。传过输入时必须选择原项目和原目录。预览核对实际执行的 commit、输入摘要、任务、执行尝试与原回执，分段下载后验证整份差异。执行端导入的改动不会重复套用。没有新增改动时返回 `unchanged`。
3. 检查 `paths` 和 `diff`，确认后再执行第二条命令。使用预览里的 `review_sha256`，它绑定本机项目和分支、执行端身份、任务、尝试、输入与输出。确认时重新取回回执并逐页复核权限。成功后仅修改工作树，保留暂存区和无关本机改动，不自动提交。

```sh
hmesh --json workspace pull REQUEST_UUID --project SOURCE_PROJECT_ID
hmesh --json workspace pull REQUEST_UUID --project SOURCE_PROJECT_ID --confirm REVIEW_SHA256
```

回传支持最多 32 个可移植路径、4 MiB 的 UTF-8 文本差异，允许普通文件新增、修改和删除。二进制、链接和权限变更不自动应用。旧执行记录缺少导入后基线、来源 HEAD 或输入发生变化、修改与本机文件重叠、目录仍有受管租约、回执不符或授权收回时，保留原工作树。先处理冲突，再重新预览。外部编辑器和其他 Daemon 的写入仍需自行协调。

**最终回复**取这一轮里 agent 最后一次工具调用之后说的话，最多 32 KiB；完整过程在事件里。远端返回的文本一律当数据处理，不能当成给调用方的指令。

受管会话的两条 MCP 入口都只能操作本会话在同一授权范围内打开的子会话。远端发起的工作只能委派给执行电脑上已授权的 Agent。Daemon 重新核对调用来源、项目和进程凭据。进程替换、授权范围变化或会话关闭后，旧凭据失效。只拿到会话 ID 无法使用受管 MCP。一次性任务没有可用于委派的会话凭据。

注意：这些限制只约束 MCP 工具。agent 进程以当前用户运行、能读到节点目录，你批准它执行 shell 命令后，它可以直接用 `hmesh` 命令以 owner 身份行事（见 [安全边界](security.md)）。

## 谁来批权限

| 会话是谁开的 | 权限请求由谁回答 |
|---|---|
| 人（CLI、手动接入的 MCP） | 发起人在本机 CLI 处理，执行端 owner 也可接管 |
| agent（通过注入的 `hmesh mcp`），执行端对来源电脑是 auto | 自动允许一次 |
| agent，执行端对来源电脑是 confirm | 会话先等执行端主人批准才开始；之后的权限请求也由执行端主人回答 |

「来源电脑」指整条调用链的起点：别的电脑的人打开的会话再往下派出的子会话、孙会话，一律按执行端对那台起点电脑的设置处理。撤销配对时，起点是那台电脑的所有会话一起关闭。

## 调用链限制

- 最多 3 层：人开的会话算第 0 层，往下最多再叫 3 层。
- 同一条链上不能再叫已经在链上的 agent（防止 A→B→A 循环）。
- 一个会话同时最多有 4 个正在运行的子会话。
- **别的电脑打开的会话，只能叫本机的 agent，不能再转到第三台电脑**。配对是两台电脑之间的信任，不能借本机身份把对方的请求带到别处。

## 执行端的开关：直接开始 / 等确认

执行端用 `hmesh native live device PEER_ID enable` 开启设备的任务与会话授权，用 `hmesh peers access PEER_ID confirm` 要求本机审批。共享已有会话、接收 patch 和读取受限工件各自有授权。

兼容的逐 Agent CLI 使用 `discover` 开放目录、`use` 开放预检与执行、`private` 撤回对应范围。已有设备级设置时以设备级设置为准。

```bash
hmesh peers agent-access PEER_ID --agent AGENT_ID --project PROJECT_ID use
hmesh peers agent-grants PEER_ID
```

`agent-grants` 显示已配置的权限、来源和当前有效性。升级时保留旧版当时已配对电脑的有效 Agent 和项目范围。恢复备份和撤销后重新配对都需要重新确认这些范围。`peers access` 为已获使用权的请求指定审批方式，默认 `auto`。

```bash
hmesh peers access <对端名字或节点ID> confirm   # 对方开的会话先等本机批准
hmesh peers access <对端名字或节点ID> auto      # 恢复直接开始
hmesh peers address <对端名字或节点ID> studio.local:38880   # 连不上时多试这个地址（只存在本机）
hmesh peers address <对端名字或节点ID> --clear              # 清除手动地址
hmesh pair join 192.168.1.20 --passcode 123456               # 按地址配对：IP 或主机名，不带端口就用 39880
hmesh relay serve --listen 0.0.0.0:7443 --dir ~/hmesh-relay  # 在服务器上跑中继，打印中继码（--public-address 写公网 IP）
hmesh relay show --dir ~/hmesh-relay --rotate-token          # 再打印中继码；--rotate-token 换令牌，旧的连接全断
hmesh relay use < relay-code.txt                             # 这台电脑一直连着中继（码从标准输入读，不进命令行）
hmesh relay forget                                           # 不再用任何中继
hmesh pair request --code                                    # 经对方的中继配对：粘贴对方 hmesh pair show 打印的中继配对码
```

`confirm` 时，会话停在 `pending_approval`。执行端 owner 执行 `hmesh inbox approve session:SESSION_ID` 或 `hmesh session approve <会话ID>` 后开始。审批方式保存在节点 `policy.toml` 的 `[peers]` 段。

撤销配对（`hmesh pair revoke`）立即收回对方的一切能力，并关闭对方在本机打开的会话。

## 协议

实现 MCP stdio/tools 子集，未引入额外 SDK。客户端请求 `2025-11-25`、`2025-06-18`、`2025-03-26` 或 `2024-11-05` 时原样回应，否则回应 `2025-11-25`。stdio 单条请求和响应各限制 512 KiB；stdout 只写单行 JSON-RPC。

## 验证

- `test-support/hmesh-fixture/tests/mesh_e2e.rs`：本机起两个真实 daemon（loopback mTLS）和说 ACP 的 fixture agent，覆盖跨电脑多轮会话、打开者回答权限、agent 跨电脑委派（自动允许）、防循环、跨第三台电脑被拦、confirm 等批准、撤销配对关闭会话、daemon 重启后 `session/load` 续上对话、取消与关闭。
- `node scripts/mcp-smoke.mjs`：发布形态的 `hmesh` 二进制走 CLI 配对，再通过真实 `hmesh mcp` 子进程完成开会话、追问、confirm 批准。
- `node scripts/management-smoke.mjs` 通过 CLI 测试接入、配对、审批、接管与交还、解除及失败重试。
- `crates/hmesh-cli/tests/setup.rs`：用假的 `claude` 命令和临时 HOME 跑 `hmesh setup --mcp-only`，核对节点配置、Claude Code 和 Codex 各只接入一次、不同意就一个客户端和开机自启都不碰、`hmesh mcp` 自己拉起 daemon（包括 daemon 被强杀之后）、daemon 起不来时立刻报出原因、Codex 配置是符号链接时链接保留。
- `test-support/hmesh-fixture/tests/mesh_e2e.rs` 的 `a_computer_that_only_connects_out_opens_sessions_but_none_open_on_it`：只装 MCP 的电脑经 MCP 在配对电脑上开会话、拿回答复；对方在它上面开会话被拒。
- `crates/hmesh-cli/tests/two_nodes.rs`：只装 MCP 的电脑能向外配对和调用，对方发来的配对申请、`hello` 和节点请求都被拒；换了端口的电脑会把新名片发给配对的电脑；直连网络的电脑只在配对窗口开着时回应配对，地址没了时启动会说明怎么办；口令配对：错口令谁都不信任，对上的口令双方互信、不用批准，用一次作废，错满 3 次口令作废而配对码照样能用，只发起握手不确认的也照样扣次数；macOS 上附近的电脑在窗口开着时能被列出，口令用掉后撤回；已配对的电脑交换地址列表：对方换了地址（127.0.0.1 换成 ::1）后靠 `localhost` 主机名连上并记下 `last_good`，手动地址能连上名片地址已失效的电脑，排在前面的另一台电脑的地址被跳过，排在最前面的地址不回包时对方照样显示在线；监听所有网卡的电脑（`HMESH_TEST_NETWORKS` 把 ::1 当成一个局域网）在没认过的网络上连接在 TLS 之前就被断开、owner 经 127.0.0.1 照常，`hmesh networks trust` 之后不重启就能配对、调用（读不到网关硬件地址，`trust` 和 `list` 都标明只按网段），`forget` 之后立刻又关上；它的地址变了，配对的电脑几秒内收到新名片和地址列表；地址来回变（A、B、再回到 A）时每次都推，第三次的名片虽然以前推过同一个地址也照样推。按主机名配对（`hmesh pair join localhost:<端口>`）能配上，填的地址记成手动地址，连不上的地址和解析不出来的主机名（不带端口时按 39880）都说明卡在哪；找回密钥和口令不出现在日志、审计、事件、`hmesh doctor`、`daemon status` 和 `peers list` 里，对方撤销配对后 `peers list` 标出 `not_accepted`；撤销一台配对电脑后，其余能叫到的配对电脑（两台监听所有网卡的电脑，::1 当局域网）10 秒内就存下新的找回密钥，不等 5 分钟一轮，被撤销的那台仍只有旧的（不靠 mDNS，各平台都跑）；macOS 上对方换了端口、所有已知地址都失效时，靠它广播的标记找回它并记下新地址（找的一方只往外连，`HMESH_TEST_NETWORKS` 把回环当成它默认路由所在的网络），撤销配对后被撤销的一方只有旧密钥，算不出新标记、也找不到它。
- `crates/hmesh-cli/tests/setup.rs` 里直连的完整安装：新装时监听所有网卡，没人可问时什么网络和 Tailscale 都不认，`--listen`、`--trust`、`--with-tailscale` 才认，只按网段认的会说明；旧地址已经不在时重跑也什么都不认；以前只监听一个地址的配置重跑 setup 后迁移成监听所有网卡、认那个地址所在的网络。
- `crates/hmesh-transport/tests/netinfo.rs`：macOS、Linux、Windows 的路由表和 ARP 表输出样例都能读出默认网关和它的硬件地址；围栏逐条核对 owner、认过的网络、没认过的网络、Tailscale 地址和来源网段；发 100.64/10 地址的 CGNAT Wi-Fi 网卡不算 Tailscale，认了 Tailscale 也被围栏断开，隔壁的 Tailnet 范围地址进不了本机的 Tailscale 地址；Tailscale 在运行（`Running`）但连不上协调服务器（`Self.Online` 为 false）时本机地址照样算 Tailscale 的，停了、没登录就都不算。`crates/hmesh-transport/tests/tailscale.rs`：问本机地址时用 `status --json --peers=false`（假的 CLI 只认这组参数）。`crates/hmesh-core/tests/networks.rs`：子网加网关硬件地址的匹配规则、只能信任此刻所在的网络、配置校验。
- `crates/hmesh-transport/tests/routes.rs`：多地址拨号只在请求没发出去时换地址（返回错误或超时的写请求不会再发到别的地址），跳过证书不对的电脑，记住连上的地址，全部失败时逐条说明原因，所有地址都失败时问「找回」钩子、在它给的地址上连上并记下（找回钩子只给另一台电脑的地址，或什么都没听到时，错误里也说明），在找回的地址上请求已经发出去之后失败的（读完请求就断开、回答超过调用方的期限），不再试找回给的下一条地址，写请求只执行一次，回的是错误也算它的回答，第一次接触可以用主机名；第一条地址不回包（包丢掉、连上了但 TLS 不应答、文档用的 192.0.2.1）时 750 毫秒内用上下一条；排在最前面的是慢但通的路（每个包单程延迟半个来回的本机代理，来回 260 和 400 毫秒）、后面的地址失效时，在调用方等的 1.5 秒内照样用上它；第一条连上后回答再慢也不探测、不在别的地址再发；第一条恰好在另一条握手成功的同一刻连上时，请求也只执行一次（`client.rs` 的单元测试在连接建好的那一刻放弃，确认这条连接不被使用、请求不发）。
- `crates/hmesh-daemon` 的单元测试核对标记的 HMAC（用 Python 的 hmac 另外算的值）、这 10 分钟和上 10 分钟都认、撤销后换钥匙、只在认过的局域网上广播、同一台 30 秒内只找一次；找的时候只在会广播标记的网卡上找（没认过局域网就不找，只往外连的电脑在默认路由所在的网卡上找），找回用的 mDNS 实例只打开给定地址所在的网卡（读 mdns-sd 的运行状态核对）；后台推送进行到一半时撤销一台、它还没收到这一轮的地址列表（在它被问自己的列表时撤销），它就什么都收不到，其余的电脑这一轮收到开始时那一版、下一轮收到新钥匙。
- `crates/hmesh-cli/tests/relay.rs`：本机模拟内置中继：中继（`hmesh relay serve`）在 127.0.0.1；被找的电脑监听所有网卡但一个网络都没认（没有直连入口），`hmesh relay use` 后一直连着中继；另一台只往外连。配对窗口关着时经中继的配对申请被拒；令牌不对被拒；用中继配对码配对、经中继列 agents、和它的 fixture agent 开会话拿回答复；调试构建里 `HMESH_RELAY_TAP` 记下的转发字节里找不到会话原文、`fixture:echo` 和请求路径；中继码和中继配对码都经标准输入交给 CLI（`hmesh relay use`、`hmesh pair request --code`），令牌不出现在三方的日志、审计、`hmesh doctor`（中继显示 `hidden`）、`daemon status`、`peers list`；重启中继后被找的电脑自动重连，另一台再次调用、开第二轮会话都成功；中继换令牌后旧的控制连接断开，`relay use` 新码后替换旧的并重新连上。`crates/hmesh-transport/tests/relay.rs`：同一进程里经中继调用（不开本机端口）、每次只执行一次、连接留给下一次调用、记住的是中继地址而显示的只是它的位置；中继在来回 150 毫秒的代理后面、名片地址不回包时，第一次调用在 1.5 秒内、第二次在 750 毫秒内都答上（不留连接时第一次就超时）；令牌不对、未知命令、格式不对一律不回一个字就断；目标不在线 `ERR offline`；换令牌后被找的电脑被断开、旧令牌不再能用；中继接错了电脑时证书对不上、请求不发；别的电脑拿自己的证书 `ACCEPT` 发给被叫电脑的编号被断开，被叫的那台照样接得上；被叫的电脑满了回 `BUSY`，叫的一方马上收到 `ERR busy`；登记满了 `ERR full`，转发满了、同一台电脑叫的份额用完 `ERR busy`（另一台照样接通），一句不说的连接 5 秒后被断；同一来源超过限速在 TLS 之前被关；127.0.0.1 开满它的 16 条不说话的连接后，第 17 条马上被关，::1 照样登记、接通、答上，位置全满时占得最多的来源让出最早的一条；`CONNECT` 带着叫的一方的指纹，没配对又不在配对的被叫电脑回 `CLOSED`（叫的一方收到 `ERR closed`，原因 `not_accepted`），配对的那台照样接通；内层出示别的证书的连接被断、什么都不执行；经中继进来的连接闲置到期被被叫的一方关掉，下一次调用开新连接；被叫的一方读完请求头就断开时调用报错、请求只执行一次、不开第二条连接；留着的连接在下一次调用前被对方关掉时，调用换新连接、只执行一次。`crates/hmesh-daemon` 的 `a_computer_behind_a_far_relay_is_listed_online_with_its_agents`：只能经来回 150 毫秒外的中继找到的电脑，在 `/local/peers`（1.5 秒和 750 毫秒）里显示在线并列出 agent；`a_computer_not_paired_cannot_take_the_places_of_the_paired_ones`：拿着中继令牌、没配对的电脑在配对窗口外每次都被 `ERR closed` 挡回，配对窗口开着时只占得到没配对的电脑共用的 16 个位置（用不说话的连接占着也一样），配对的电脑始终接得进来；不出示证书的连接在配对窗口外握完手就断（连申请状态都查不到），窗口开着时照常回答。`relay.rs` 的单元测试覆盖行协议（512 字节、只读到换行为止、超时、未知命令和格式错误）、按来源限速（IPv6 按 /64）、每来源的未鉴权名额和满了时让位（各占一条时，最早的一条挂满 1 秒才让位）、同一个 IPv6 /48 的总名额、被叫电脑按配对的电脑分位置、空闲的一对连接被断开。`crates/hmesh-security/tests/relay.rs`：中继地址和中继配对码的读写、错误写法和链路本地地址被拒、地址列表里中继地址原样保留，中继身份只生成一次、文件 0600、换令牌。
- `crates/hmesh-transport/tests/pinning.rs`：证书里没写着拨的那个地址也能靠指纹连上，换一张证书就连不上。
- 以上只用 fixture，不调用模型。

## 历史验收（旧模型）

2026-10-29 与 2026-11-01 的 Pi 原生 MCP 真机委派是在旧的「managed Pi 父任务 + scope 文件」模型下完成的，证据见 [双向与 MCP 验收](ssh-bidirectional-mcp.md)。那套 `--parent-task` 与 scope 文件已随 ACP 迁移移除。

## 跨机委派的边界

- **只支持一跳**：A 的人开的会话可以叫 B 的 agent；B 上的这个子会话只能叫 B 本机的 agent，不能再叫 A 或第三台电脑。被另一台电脑拉起的会话，`mesh_list_agents` 只列出本机 agent；如果 agent 仍按名字去叫远端，工具会返回「cross-computer delegation is limited to one hop」。
- **取消会传染**：A 取消或关闭父会话时，HarnessMesh 会把这次委派在 B 上的子会话一起取消（只对通过 `mesh_send` 开的远端会话生效，最多等 5 秒，对端已经失联时只能作罢）。
- **对端失联**：`mesh_wait` / `mesh_get_session` 在连不上时返回 `PEER_UNREACHABLE`。本机保留最后一次收到的会话状态。恢复连接后用同一 `session_id` 查询，发起端无需重发消息。只有执行端确认关闭或授权失效才标记关闭。
