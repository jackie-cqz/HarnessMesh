# 在原生会话里委派和查收

本机通过 CLI 配置共享，日常派活留在 Agent 原生客户端。在线会话由当前宿主持有。它关闭、切换目录或失去权限后，HarnessMesh 不会新建替代会话，也不会自动恢复历史。

## 可用范围

| 宿主 | 已验证入口 | 限制 |
| --- | --- | --- |
| Pi 1.4.0 | 扩展收单、`/mesh` 发起、指定原会话收取回执 | 需要精确匹配当前会话和项目。发起端默认主动查询。 |
| DeepSeek Harness Web 0.2.2-rc.5 | 插件向已在内存的指定 Agent 发送 `followup`，依据原生轮次上报 | 只识别已选定的 Web 宿主会话。不能证明浏览器标签页仍在前台，不承诺单轮远程中止。 |
| Codex CLI 0.177.1 | 通过 MCP 查找、派活、查询原请求 | 可订阅 MCP 状态通知，正文需主动查收。app-server 的内存列表不能证明桌面窗口持有权，自动写入和唤醒关闭。 |

上述版本在 macOS 隔离环境验证。未经验证的宿主版本不发布接单能力。接单插件会继承宿主进程权限，安装前检查文件变更、命令、项目目录和本地配置。当前远端轮次关闭工具调用，适合文本分析与原会话上下文核对。请勿将涉及机密的对话共享给不应获得其内容的来源。

## 1. 准备接单宿主

以下占位符使用本机实际值。每台电脑使用各自的节点目录 `$NODE`。Daemon 已运行，两台电脑已配对，原生配置档已完成 MCP 登记。没有配置档时先用 `hmesh --data-dir "$NODE" --json integrations install pi` 或相应产品检查安装计划，核对后加上 `--confirm <计划摘要>` 执行。

```sh
hmesh --data-dir "$NODE" --json native live project "$PROJECT_DIR"
hmesh --data-dir "$NODE" --json integrations plugin pi --project "$PROJECT_ID"
```

第一条返回 `project_id`，第二条预览要安装的内容。需要允许输出正文时，预览命令加上 `--return-text`。如果这台 Pi 也会发起委派，可在预览时单独选用 `--return-mode notify,deliver_result,wake_origin`。`deliver_result` 同时要求 `--return-text`。

确认预览后，在相同命令后追加 `--confirm "$CONFIRM"`。请使用本次预览里的 `confirm` 字段。按返回的 `cwd` 进入项目，执行 `launch` 指定的命令。Pi 使用 `pi -e <托管目录>/index.mjs`。已有 Pi 进程不会自动加载新扩展。

DSH 改用下列预览。需要原生会话 ID，不能用标题、项目名或另一台电脑看到的共享引用代替。

```sh
hmesh --data-dir "$NODE" --json integrations plugin dsh --project "$PROJECT_ID" --session "$DSH_SESSION_ID" --return-text
```

确认后用 `dsh web --patch <托管目录>/harnessmesh.patch.yml` 启动宿主，在 Web 中自行打开该项目的指定会话。插件只监听已激活实例，不代替用户加载历史。两种插件都通过本地 stdio 子进程连接 Daemon，模型凭据继续由客户端管理。

## 2. 给明确的来源共享窗口

双方分别允许对端发现。在发起端打开跨电脑委派，接单端打开对应设备授权，然后共享一个已核对的在线会话。对端只能拿到会话引用，不能用本机原生 ID 猜测其他窗口。

```sh
# 两端分别执行，PEER_ID 是另一端的节点 ID
hmesh --data-dir "$NODE" native discovery "$PEER_ID" enable

# 仅发起端
hmesh --data-dir "$NODE" native scope "$SOURCE_PROFILE" cross-computer --discoverable

# 仅接单端
hmesh --data-dir "$NODE" native live device "$SOURCE_NODE" enable
hmesh --data-dir "$NODE" --json native live list
# 选择 list 中的原生会话，确认在其中发起一轮验证。此操作可能产生模型费用
hmesh --data-dir "$NODE" native live verify "$SESSION_REF" --allow-model
# 重新查看，确认目标 current、online、verified 均为 true
hmesh --data-dir "$NODE" --json native live list
hmesh --data-dir "$NODE" native live share "$SESSION_REF" --source "$SOURCE_NODE" --profile "$SOURCE_PROFILE" --allow-result
```

验证只对该窗口有效。Daemon 先核对程序版本，再等待宿主报告同一个请求的轮次开始与成功结束。验证有效期为一小时。已确认的插件配置发生变化时，旧窗口、共享和待送事件都会失效。请释放空闲的旧实例，重启插件，在新窗口重新验证和共享。

`--allow-result` 允许指定来源查看结果正文。只共享状态时省略它。现有审批策略继续生效。若请求待审批，在接单端核对后执行 `hmesh --data-dir "$NODE" native live approve "$REQUEST_ID"`。

## 3. 从发起端操作

Pi 的 `/mesh` 命令只在已登记并空闲的会话中运行。先查找，再按当前清单的编号选择。选择凭据仅在内存中保存，最多有效 60 秒，过期后重新查找。

```text
/mesh find <目标节点 UUID>
/mesh send 1 请概括刚才核查的退款失败原因
/mesh get <目标节点 UUID> <请求 UUID>
/mesh cancel <目标节点 UUID> <请求 UUID>
```

想改变某一单的回传方式，可用 `/mesh send 1 --return notify 检查上一轮结论`。已开启多种能力时，每个请求仍只选择一种。操作和确认分开记录。

| 模式 | 本机行为 | 成功凭据 |
| --- | --- | --- |
| `pull` | 默认。按原请求号查收 | 用户或 MCP 主动查询 |
| `notify` | 仅提示请求号，不写聊天或调用模型 | 原宿主的通知 API 接受调用，不代表用户已读 |
| `deliver_result` | 显式标记远端数据，作为自定义消息进入原生会话，不启动轮次 | 在该分支核对请求号、事件号和消息内容 |
| `wake_origin` | 仅用固定本地提示和请求引用启动一次原会话轮次，不传入远端指令 | 收到匹配的原生轮次开始事件 |

Codex 使用 `hmesh --data-dir "$NODE" mcp --profile "$SOURCE_PROFILE"` 提供的 `mesh_live_session`。先用 `find` 取得目标引用与选择凭据，再用 `send` 传入 `node_id`、`session_ref`、`selection`、新生成的 `request_id` 和 `message`。后续的 `get`、`cancel` 保留原 `node_id` 和 `request_id`。MCP 不替原生窗口请求自动回传。

## 4. 遇到中断

- 收到超时或连接失败后，先查原请求。切勿换新请求号重派同一操作。
- 插件在调用前写入本机意图，在宿主确认开始后记录轮次，最后写入终态凭据。记录位于节点目录的 `native-host-intents` 下，不包含原始消息、回复正文或密钥。
- 无法区分用户同时输入的内容时，插件停止该通道，不把用户回复归给委派。若出现 `checking`，接单端可用 `hmesh --data-dir "$NODE" native live reconcile "$REQUEST_ID"` 核对。凭据不足时保留待核对。
- Pi 中止执行后暂停继续接单，防止误触发下一项。先核查原请求，再在准备就绪时重新加载插件并核对共享。
- 取消共享使用 `native live unshare "$SESSION_REF" --source "$SOURCE_NODE" --profile "$SOURCE_PROFILE"`。释放会话使用 `native live release "$SESSION_REF"`。解除整个产品前先预览 `integrations detach pi` 或 `integrations detach dsh`。

## 隔离验收

不调用真实模型的检查包括以下三项。Codex 探测会启动隔离的 app-server，使用回环接口和临时内存线程。

```sh
node --test scripts/native-hosts.test.mjs
node scripts/pi-native-host-smoke.mjs --commands
node scripts/codex-native-probe-smoke.mjs
```

已有回环 app-server 时，可用 `node integrations/codex/probe.mjs ws://127.0.0.1:端口 线程UUID 项目绝对路径` 只读检查指定线程的内存状态与目录。未匹配时返回 `unavailable`，不启动线程、不读取历史正文、不尝试恢复。

以下测试需要已安装的对应客户端和已配置的 Pi DeepSeek Flash 模型。每个 `--allow-model` 命令都可能产生费用。DSH 夹具只接受官方 DeepSeek 端点。真实接单端使用独立临时目录。双节点命令需要先构建 `hmesh`。

```sh
node scripts/pi-native-host-smoke.mjs --allow-model
node scripts/pi-native-host-smoke.mjs --allow-model --dsh
node scripts/pi-native-host-smoke.mjs --allow-model --returns
node scripts/pi-native-host-smoke.mjs --allow-model --cancel
node scripts/codex-pi-live-smoke.mjs --allow-model
```

前四项使用可控的本机桥接夹具。最后一项使用真实 Codex CLI、真实 MCP、两个隔离节点和同一个真实 Pi 会话。Codex 的模型由本地 Responses 夹具驱动，仅在临时配置中允许 `mesh_live_session`，不改变日常工具审批。第二单必须找回第一单提供的随机值，且两次轮次引用必须不同。

接口资料可查阅 [Pi 扩展](https://docs.pi.dev/latest/extensions)、[DSH 插件开发示例](https://github.com/deepseek-ai/deepseek-harness/blob/master/docs/cookbook/extension-cookbook.md)、[Codex app-server](https://developers.openai.com/codex/app-server/) 和 [Codex MCP 工具配置](https://developers.openai.com/codex/config-reference/)。
