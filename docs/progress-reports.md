# 进展上报：每台电脑上的 agent 干到哪了

面板的「进展」页把本机和每台配对电脑上的 agent 汇总在一处：谁在干什么、干到哪、哪里卡住、哪里在等你。一行是一条**工作线**，也就是「一个 agent 在一个地方做的一件事」。

| 工作线 | 怎么来的 | 归在哪条线上 |
|---|---|---|
| HarnessMesh 自己开的会话 | daemon 自动记，什么都不用装 | 一个会话一条 |
| 外部 agent（终端里的 Claude Code、Codex 等） | 钩子在每轮结束时调 `hmesh report`，或 agent 自己调 MCP 工具 `mesh_report` | 「客户端 + 工作目录」一条 |

「最近委派」按类型、执行电脑和时间查本机已留存的任务和会话轮次。首次响应丢失时，用列表的「查看原回执」核对执行端状态及当前允许读取的回复。尚未确认送达和最近确认时间会单独显示。打开原回执不会重试请求。 [原生 MCP 找回步骤](mcp.md#丢失请求-id-后找回委派)

## HarnessMesh 自己开的会话

daemon 在这些时候更新会话的工作线：

| 时候 | 状态 | 一句话进展 |
|---|---|---|
| 等对方电脑批准 | 等你 | 等待批准后开始 |
| 开始一轮 | 进行中 | 正在处理：（你这一轮说的第一行） |
| 等工具授权 | 等你 | 等待工具授权：（第一行） |
| 一轮结束 | 完成 | agent 最终回答的头几句（去掉 Markdown 和代码块，最多 400 字） |
| 停止 | 完成 | 本轮已停止 |
| 出错、agent 退出 | 卡住 | 错误原因 |
| 关闭 | 已关闭 | 会话已关闭 |

每轮结束时还记下：计划完成了几步（agent 发了计划时）、改了哪些文件（最多列 8 个）、失败了几步、一共几轮。

会话里的 agent 也可以自己调 `mesh_report` 补一句（例如「等财务确认」）。这句话和它给的链接记在这个会话的工作线上，标明是 agent 自己说的；下一轮开始时清掉。HarnessMesh 给每个会话的 agent 进程设了 `HMESH_SESSION_ID`，所以在会话里手动跑 `hmesh report`、或者 agent 调你自己配的 `hmesh mcp` 的 `mesh_report`，也都记在这个会话上；钩子（下面的 `--from`）在会话里什么都不做，因为 daemon 已经在记了。

## 外部 agent

前提：这台电脑装了 HarnessMesh 并且 daemon 在运行（`hmesh setup`，或 `hmesh init` + `hmesh daemon start`）。daemon 没在运行时，上报会丢掉，不会补发。

下面的模板默认 `hmesh` 在 `PATH` 里、节点目录是默认的 `~/.harnessmesh`。不是的话，把 `hmesh` 换成绝对路径，并加上 `--data-dir 绝对路径`。HarnessMesh 不会替你改这些配置文件。

### Pi 与 DSH 原生用量

先让原生客户端通过配置档连接 MCP，用 `hmesh native profiles` 找到对应的 `profile_id`。为这个配置档导出本机采集插件。

```bash
hmesh native observer PROFILE_ID --output /absolute/path/hmesh-pi-observer.ts
```

Pi 可用 `pi -e /absolute/path/hmesh-pi-observer.ts` 试加载，也可以保存到所用 Pi 配置目录的 `extensions` 下。DSH 使用自己的配置档 ID 导出插件，再把绝对路径挂到所用 Web 配置的 Cordis overlay 中。 [Pi 扩展事件](https://docs.pi.dev/latest/extensions) · [DSH 本地插件](https://github.com/deepseek-ai/deepseek-harness/blob/master/docs/user/develop/basic/index.md)

```yaml
- insert:
    - id: harnessmesh-native-observer
      name: '/absolute/path/hmesh-dsh-observer.ts'
```

插件默认只上传执行状态和结构化指标，受管 ACP 会话继续由 Daemon 自行采集。原生用量在执行电脑按配置档、会话和事件 ID 去重；累计快照只在同序列计算增量，有重叠的逐次计数时以逐次上报为准。只有上报明确包含同口径的总输入和缓存读取量时，面板显示命中率。费用按实际报告币种显示。

采集范围可在「Agent 接入 → 选中 Pi 或 DSH → 会话上报」设置，或用 `hmesh native usage-scope PROFILE_ID off|metrics|content` 调整。回复预览需要导出时指定 `--with-content`，并由本机 owner 开启预览。跨机分享沿用独立的进展分享授权。

### Claude Code：钩子

加到 `~/.claude/settings.json`（对所有项目生效）或项目的 `.claude/settings.json`：

```json
{
  "hooks": {
    "UserPromptSubmit": [
      { "hooks": [{ "type": "command", "command": "hmesh report --from claude-code || true", "timeout": 10 }] }
    ],
    "Stop": [
      { "hooks": [{ "type": "command", "command": "hmesh report --from claude-code || true", "timeout": 10 }] }
    ],
    "StopFailure": [
      { "hooks": [{ "type": "command", "command": "hmesh report --from claude-code || true", "timeout": 10 }] }
    ],
    "Notification": [
      { "matcher": "permission_prompt|elicitation_dialog", "hooks": [{ "type": "command", "command": "hmesh report --from claude-code || true", "timeout": 10 }] }
    ]
  }
}
```

| 钩子 | 记成 |
|---|---|
| `UserPromptSubmit` | 进行中 |
| `Stop` | 完成；还有后台任务在跑时记成进行中 |
| `StopFailure` | 卡住 |
| `Notification`（等授权、等回答） | 等你 |

`hmesh report --from claude-code` 从 stdin 读取钩子事件。默认记录状态和工作线元数据。要在本机保留所选钩子的提示词、答复摘要或错误详情，可以在对应命令加上 `--include-content`，例如 `hmesh report --from claude-code --include-content`。工作线按 Claude Code 启动目录归组，优先使用 `CLAUDE_PROJECT_DIR`，再使用事件的 `cwd`。命令只在出错时写 stderr，总是退出 0，最多 4 秒。保留模板里的 `|| true` 可以兼容没有 `report` 的旧版 CLI。

### Codex：notify

接入 Codex 时，HarnessMesh 会同时配置每轮结束通知。原来的通知程序会收到同一个事件，解除接入时会恢复原通知配置。

已经接入 Codex 的本机可以单独启用。用 `hmesh native profiles` 查到 Codex 的配置档 ID，先预览，再用返回的 `confirm` 应用。

```bash
hmesh --json native codex-notifications <profile-id>
hmesh native codex-notifications <profile-id> --confirm <confirm>
```

保存后可以直接新建 Codex 对话。已经加载的对话继续使用原通知配置，切回原标签也一样。要在原对话启用上报，请完全退出并重启 Codex 桌面端，再打开原对话继续。

每轮结束后，同一 Codex 会话的进展更新为「完成」。默认记录会话标识、项目归属和状态。需要看最近一条回复时，在「Agent 接入 → Codex → 会话上报」选择「完成状态与回复预览」，再保存上报范围。CLI 对应 `hmesh native usage-scope <profile-id> content`。开启后的下一轮会保存最新一条回复的预览。改回「仅完成状态」会清除已保存的预览。跨机分享需要独立授权。

此通知提供状态和回复，Token、缓存和费用仍按实测来源展示。通过 HarnessMesh 执行的受管会话沿用自己的任务回执。

### 任意 MCP 客户端：`mesh_report`

接了 HarnessMesh MCP 服务器（见 [MCP 文档](mcp.md)）的 agent 都能用 `mesh_report`：

| 参数 | 说明 |
|---|---|
| `state` | `working`（进行中）、`waiting`（等你）、`blocked`（卡住）、`done`（完成） |
| `summary` | 一句话进展，保留前 400 字 |
| `title` | 可选，这件事是什么 |
| `links` | 可选，最多 4 个 `{label, url}`，只收 `http` 和 `https` |

客户端名取自 MCP `initialize` 里的 `clientInfo.name`（`codex-mcp-client` 记作 `codex`，和 notify 一致），agent 自己不能改；工作目录是 MCP 服务器启动时所在的目录。所以同一个目录里，Claude Code 的钩子和它调的 `mesh_report` 落在同一条工作线上。

通过原生配置档认证的 MCP 上报按稳定的配置档 ID 单独归组，显示 owner 配置的 Agent 名和客户端类型。它的工作线不与同目录的其他配置档合并。

钩子是主路：每轮都会记，不靠 agent 记得去调。`mesh_report` 适合 agent 想主动说一句的时候，例如做到一半发现缺权限。

### 手动

```bash
hmesh report --state blocked --summary "staging 数据库连不上，等运维开白名单" --link "工单=https://example.com/t/42"
```

`--folder` 默认是当前目录，`--client` 和 `--agent` 可以自己起名，`--thread` 给一个固定的键（字母、数字和 `._:-`，最多 128 字节）就不按目录归线。和钩子不同，手动上报出错时退出码非 0。

## 配对的电脑

执行电脑按当前授权返回工作线。配对端可以查看自己发起的会话进展和 owner 明确共享的会话。只有列出权限时显示会话状态，具备阅读权限时同时显示对话摘要。隐藏会话从进展中移除。每台电脑只汇报本机的执行和上报记录。 [会话共享](mcp.md#共享已有会话)

独立上报默认只在本机显示。用固定键方便重复上报，例如 `hmesh --json report --thread deploy-api --state working --summary '已开始部署检查'`。执行端 owner 从返回值读取 `thread_id`，把下面的授权合并到原策略后用 `hmesh policy --file` 应用。只共享状态时可以省略 `content`。

```toml
[[report_shares]]
peer = "0207a87a-32ba-41a8-a1ce-d2fbd5274b97"
thread = "report:deploy-api"
content = true
```

读每台电脑最多等 3 秒，读不到不影响本机的结果。一台电脑最多交出约 384 KiB 的工作线，一页进展最多约 768 KiB，由各台电脑平分；放不下时先省已关闭的会话，再省最久没更新的，页面写明少列了几条。这样线再多，也不会超过一次读取的上限（1 MiB）。读不到的电脑只在页面上标出来：

| 标记 | 意思 |
|---|---|
| 连不上 | 这次没读到（关机、断网、超时） |
| 需要升级 | 对方的 HarnessMesh 还不支持按权限共享进展 |
| 只能往外连 | 对方是只装 MCP 的电脑，不接受连入，读不到它的进展 |

## 内容和安全

- 外部 agent 的名字、目录和说的话都是它**自报**的，面板会标「自报」。
- 所有文字都限长：进展 400 字，标题 160 字，名字 64 字；链接最多 4 个，只收 `http`、`https`，带密码的链接丢掉。
- 写入前会把这台电脑上 agent 的密钥和模型服务密钥替换掉，然后才截短：钩子交上来的进展比保留的长（最多 4000 字），密钥落在截断处也会整个去掉。agent 写的话仍可能含敏感内容，请别让 agent 在进展里写密码。
- 面板只把进展当纯文本显示，不当 HTML，也不会转给别的 agent。
- 每台电脑最多留 300 条工作线，30 天没更新的自动删掉。

## 已知限制

- 旧版 `hmesh report --from` 按客户端和目录归并，同一目录的旧版钩子可能共用一条工作线。手动上报可以用 `--thread` 分开。原生 Codex 结束上报按配置档和会话归并。
- daemon 没在运行时的上报会丢掉。
