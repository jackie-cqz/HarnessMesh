# 只读监控与本机管理

在原生客户端中派活，用 CLI 管理这台电脑。Web 只负责展示运行状态和已获准的结果。整个委派流程可以在没有浏览器的环境中完成。

## 启动与关闭

已有节点请沿用原来的数据目录。下文省略全局选项，使用非默认目录时把每条命令写成 `hmesh --data-dir "/path/to/node" …`。默认目录是用户主目录下的 `.harnessmesh`，运行包启动器默认使用包内的 `data`。

```sh
hmesh daemon ensure
hmesh panel
```

`daemon ensure` 复用正在运行的服务，必要时在后台启动。全新本机试用可用 `daemon ensure --init` 创建仅监听回环的节点。跨机请先按[双机指南](quickstart-tailnet.md)运行 `setup`。已有的仅回环节点不会自动开放给网络。

`panel` 和 `panel --monitor` 都只连接已有 Daemon。默认地址是 127.0.0.1，端口 38900，可用 `--port 38901` 更换，或用 `--port 0` 自动分配。请使用终端中打印的完整私有链接。Ctrl+C 仅结束监控，任务继续运行。需要停止节点时，在确认没有需要继续的工作后单独执行 `hmesh daemon stop`。

旧版管理页面、`--admin`、`--start-daemon` 和浏览器写接口均已移除。原脚本请改为先运行 `daemon ensure`，再按需运行 `panel`。升级前打开的旧标签页应关闭。保留节点目录即可继续使用原配对、项目、Agent 配置档和会话，无需重新注册。涉及版本切换时先按[备份与升级流程](local-reliability.md)操作。

## 运行与进展

- 「当前任务」显示执行中和等待中的工作，「近期结果」列出已结束的任务，「委派关系」展示发起和执行电脑。
- 侧栏按电脑和 Agent 筛选。展开一行查看获准的摘要、结果预览、请求号和用量。缺失的 Token、缓存读写和费用不会显示为零。
- 监控每 3 秒同步。撤权后移除受限内容，失联后清空详情并在恢复连接时重新鉴权。查收结果请保留原请求号，见[原生会话与回传](native-hosts.md)。
- 「设置」提供语言、外观、版本和手动检查更新。语言与主题保存在当前浏览器的本机地址下。任务内容和名称按原文显示。只有手动检查更新时才向 GitHub 查询正式发布标签。

## 接入本机 Agent

以 Codex 发起、Pi 受管接单为例。先安装并登录两个客户端。下面大写标识符代表上一步的实际返回值，所有操作在对应电脑本机执行。

```sh
hmesh integrations list
hmesh integrations probe codex
hmesh --json integrations install codex
hmesh integrations install codex --confirm HASH
hmesh native profiles
hmesh agent verify-mcp PROFILE
hmesh native scope PROFILE local
hmesh agent status codex
```

先核对预览中的文件、命令和变更，再用其中的 `confirm` 值确认。若已配置且没有确认码，直接检查配置档。重新加载 Codex 的 MCP 配置。本机握手只验证 MCP 入口，实际在线状态以客户端连接为准。需要手动导入配置片段的产品见[集成清单](integrations.md)。

`hmesh agent status` 同时查看本机配置档、已登记接收端、旧 MCP 条目及清单缓存。指定产品名时检查该产品。需要重新扫描所有产品时运行 `hmesh agent scan`。旧数据存在同款多个配置档时，先用 `hmesh agent select-native PROFILE` 选择保留的身份。

## 安装 ACP 适配器

```sh
hmesh agent detect
hmesh agent install pi
hmesh --json project add "/absolute/path/to/test-project"
hmesh --json agent prepare pi --project PROJECT_ID
hmesh agent verify AGENT_ID --allow-model
hmesh task watch TASK_ID
hmesh native receive AGENT_ID enable
hmesh agent status pi
```

已安装的适配器可以跳过安装。内置 ACP 的产品沿用客户端入口。使用 `projects` 数组中的 `project_id` 和登记结果的 `agent_id`。若 Pi 也已接入 MCP，可在 `prepare` 时追加 `--profile PROFILE` 绑定已验证的本机配置档。没有返回 Agent ID 时先查看 ACP 与登记状态。运行验证会调用模型，成功后再开启接单。暂停使用 `native receive AGENT_ID disable`。原生窗口接单另见[插件与窗口验证](native-hosts.md)。

## 项目、工作区和历史会话

| 目的 | 本机命令 |
| --- | --- |
| 登记多个目录 | `hmesh project add PATH_A PATH_B` 或 `hmesh project add --pick` |
| 列表及重命名 | `hmesh project list`、`hmesh project rename PROJECT_ID NAME` |
| 隐藏、恢复、移除 | `hmesh project hide PROJECT_ID`、`restore PROJECT_ID`、`remove PROJECT_ID` |
| 设置默认目录 | `hmesh agent session-default AGENT_ID --project PROJECT_ID` |
| 查看工作区及 Git 状态 | `hmesh agent workspace AGENT_ID`、`hmesh agent git AGENT_ID` |
| 更改工作区 | `hmesh agent workspace AGENT_ID --mode git-worktree --git /absolute/path/to/git --require package.json` |
| 恢复共享工作目录 | `hmesh agent workspace AGENT_ID --mode shared` |

文件夹对话框只由本地 CLI 主动打开，取消不会登记任何目录。移除仅删除允许移除的项目记录，磁盘文件保留。更新工作区时提供完整的 Git 与检出要求，可重复使用 `--require`。

`hmesh project folders` 列出适配器能发现的历史目录，`hmesh project folders PATH --refresh` 可在登记目录前预览会话。`hmesh session mark SESSION_ID --title NAME --pinned true --hidden false` 只更新本机显示，传空标题可恢复原标题。

检查已有历史前请确认适配器支持列出和恢复会话。先在原客户端释放目标会话，再用精确 ID 接管。

```sh
hmesh project history PROJECT_ID --refresh
hmesh session adopt --agent AGENT_ID --project PROJECT_ID --native-id NATIVE_ID --released-by-owner
hmesh session shares PEER_ID
hmesh session share SESSION_ID --peer PEER_ID --read-history
hmesh session unshare SESSION_ID --peer PEER_ID
hmesh session handback SESSION_ID
```

`session share` 替换该会话对指定电脑的权限，默认只允许列出。可增加 `--read-usage`、`--read-current-result`，允许追加需同时指定 `--append --use-context`。交还完成后再由原客户端打开。插件绑定的在线窗口使用 `native live share`、`unshare`、`release`，与受管历史分开管理。

## 电脑与授权

在接收端执行 `hmesh pair show`，在发起端执行 `hmesh pair request --code`，按提示输入配对码。接收端使用 `hmesh inbox` 找到请求，通过独立渠道核对发起端 `node show` 中的完整指纹后再批准。

```sh
hmesh inbox approve pair:REQUEST_ID --expect-fingerprint FINGERPRINT
hmesh peers list
hmesh native discovery PEER_ID enable
hmesh native live device PEER_ID enable
hmesh peers access PEER_ID confirm
```

双方各自开启发现。设备授权和审批方式由执行端设置，发起端运行 `hmesh native scope PROFILE cross-computer --discoverable`。设备授权覆盖可接单的 Agent 与可用项目。已有会话正文授权需另外检查。暂停设备接单用 `native live device PEER_ID disable`，撤销配对用 `pair revoke PEER_ID`。

## 找回回执与停止指定轮次

发起端用 `hmesh request list` 查询本机保留的受管任务或会话请求。列表支持 `--kind task`、`--kind session`、`--node-id`、`--since`、`--limit` 和 `--cursor`。断线后先找回原请求，再查执行结果。以下示例针对受管会话，任务改用 `--kind task`。

```sh
hmesh request list --kind session --limit 10
hmesh request show REQUEST_ID --kind session --include-result
```

只有确认要停止该轮时才运行 `hmesh request cancel REQUEST_ID --kind session`。取消绑定原请求号。用 `hmesh task artifacts REQUEST_ID` 可以列出任务中获准读取的工件，保存时使用 `hmesh task download`。原生插件窗口用 `hmesh native live get REQUEST_ID --profile PROFILE_ID --node NODE_ID`。

执行端可用 `hmesh progress` 查看进展，按三项标识查本机执行回执。需要停止这轮时将 `receipt` 换为 `cancel`。

```sh
hmesh progress receipt SESSION_ID --source-node-id SOURCE_NODE_ID --request-id REQUEST_ID
```

## 工作待办

`hmesh inbox` 列出本机能处理的请求。用 `hmesh --json inbox watch` 持续输出变更快照。保留列表里的类别前缀和 ID，可避免不同类型的请求使用相同编号时产生歧义。

```sh
hmesh inbox show live:REQUEST_ID
hmesh inbox approve live:REQUEST_ID
hmesh inbox reject task:TASK_ID
hmesh inbox approve session:SESSION_ID
hmesh inbox show permission:SESSION_ID --key TOOL_KEY
hmesh inbox reject permission:SESSION_ID --key TOOL_KEY
hmesh inbox verify artifact:TASK_ID --artifact out/health.json --expect-json '{"status":"ok"}'
```

以上为不同请求的操作示例。确认前先查看具体内容。工具授权只能对当前有效的请求键作答，工件核验需匹配约定的内容。发起端查询执行状态用 `native live get`、`request show` 或 `task show`。

## 解除接入

停止相关任务，关闭由插件启动的宿主。运行 `hmesh --json integrations detach codex` 检查预览，再执行 `hmesh integrations detach codex --confirm HASH`。旧版没有配置档的 MCP 条目也会纳入检查。检查 `detached` 和 `pending_files`，有失败时重新预览并只重试未完成项。手工导入的副本需要在对应客户端移除。只有 ACP 登记、没有配置档的接收端可用 `hmesh agent detach AGENT_ID` 预览并追加 `--confirm HASH` 执行。

## 电脑显示名与启动

```sh
hmesh node rename "apple@MacBook Air"
hmesh startup status
hmesh startup on-demand enable
hmesh startup on-demand disable
hmesh startup plan
```

修改名称保留节点 ID。按需启动控制 MCP 能否拉起 Daemon。macOS 和 Windows 的登录启动由 `hmesh startup install` 和 `hmesh startup uninstall` 单独管理。锁定运行包的节点使用相同运行包操作。
