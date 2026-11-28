# 进展上报：每台电脑上的 agent 干到哪了

面板的「进展」页把本机和每台配对电脑上的 agent 汇总在一处：谁在干什么、干到哪、哪里卡住、哪里在等你。一行是一条**工作线**，也就是「一个 agent 在一个地方做的一件事」。

| 工作线 | 怎么来的 | 归在哪条线上 |
|---|---|---|
| HarnessMesh 自己开的会话 | daemon 自动记，什么都不用装 | 一个会话一条 |
| 外部 agent（终端里的 Claude Code、Codex 等） | 钩子在每轮结束时调 `hmesh report`，或 agent 自己调 MCP 工具 `mesh_report` | 「客户端 + 工作目录」一条 |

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
| `UserPromptSubmit` | 进行中，标题是你这一轮说的第一行 |
| `Stop` | 完成，进展是最后一条回答的头几句；还有后台任务在跑时记成进行中 |
| `StopFailure` | 卡住，进展是错误类型和详情（例如 `rate_limit: 429`） |
| `Notification`（等授权、等回答） | 等你 |

`hmesh report --from claude-code` 从 stdin 读 Claude Code 交给钩子的事件，只用事件里自带的字段（`cwd`、`prompt`、`last_assistant_message`、`error`），不读对话记录文件。工作线按 Claude Code 启动时所在的目录归（钩子环境里的 `CLAUDE_PROJECT_DIR`，没有时用事件的 `cwd`），所以 agent 进了子目录也还是同一行。它从不往 stdout 写东西（`UserPromptSubmit` 的 stdout 会被加进对话），出了错只写 stderr，并且总是退出 0，最多 4 秒。`|| true` 是再保一层：机器上的 `hmesh` 太旧、不认识 `report` 时，也不会挡住你的提问（Claude Code 把退出码 2 当作拒绝这次提问）。

### Codex：notify

加到 `~/.codex/config.toml` 的**最上面**（任何 `[...]` 小节之前）：

```toml
notify = ["hmesh", "report", "--from", "codex"]
```

Codex 在每轮结束后调用它，把事件 JSON 作为最后一个参数传进来。记成「完成」，标题是这一轮你说的话，进展是最后一条回答的头几句。Codex 只有 `agent-turn-complete` 这一种通知，所以 Codex 的工作线没有「进行中」和「卡住」。已经配了别的 `notify` 程序时，Codex 只能配一个：写一个小脚本依次调用两个。

### 任意 MCP 客户端：`mesh_report`

接了 HarnessMesh MCP 服务器（见 [MCP 文档](mcp.md)）的 agent 都能用 `mesh_report`：

| 参数 | 说明 |
|---|---|
| `state` | `working`（进行中）、`waiting`（等你）、`blocked`（卡住）、`done`（完成） |
| `summary` | 一句话进展，保留前 400 字 |
| `title` | 可选，这件事是什么 |
| `links` | 可选，最多 4 个 `{label, url}`，只收 `http` 和 `https` |

客户端名取自 MCP `initialize` 里的 `clientInfo.name`（`codex-mcp-client` 记作 `codex`，和 notify 一致），agent 自己不能改；工作目录是 MCP 服务器启动时所在的目录。所以同一个目录里，Claude Code 的钩子和它调的 `mesh_report` 落在同一条工作线上。

钩子是主路：每轮都会记，不靠 agent 记得去调。`mesh_report` 适合 agent 想主动说一句的时候，例如做到一半发现缺权限。

### 手动

```bash
hmesh report --state blocked --summary "staging 数据库连不上，等运维开白名单" --link "工单=https://example.com/t/42"
```

`--folder` 默认是当前目录，`--client` 和 `--agent` 可以自己起名，`--thread` 给一个固定的键（字母、数字和 `._:-`，最多 128 字节）就不按目录归线。和钩子不同，手动上报出错时退出码非 0。

## 配对的电脑

配对即可见，和 agent 列表一样：配对的电脑能读到这台电脑的工作线（隐藏的会话除外），这台电脑也能读到它们的。每台电脑只替自己说话：别的电脑交来的线里，不是它自己的一概不收。

读每台电脑最多等 3 秒，读不到不影响本机的结果。一台电脑最多交出约 384 KiB 的工作线，一页进展最多约 768 KiB，由各台电脑平分；放不下时先省已关闭的会话，再省最久没更新的，页面写明少列了几条。这样线再多，也不会超过一次读取的上限（1 MiB）。读不到的电脑只在页面上标出来：

| 标记 | 意思 |
|---|---|
| 连不上 | 这次没读到（关机、断网、超时） |
| 版本太旧 | 对方的 HarnessMesh 还没有进展功能 |
| 只能往外连 | 对方是只装 MCP 的电脑，不接受连入，读不到它的进展 |

## 内容和安全

- 外部 agent 的名字、目录和说的话都是它**自报**的，面板会标「自报」。
- 所有文字都限长：进展 400 字，标题 160 字，名字 64 字；链接最多 4 个，只收 `http`、`https`，带密码的链接丢掉。
- 写入前会把这台电脑上 agent 的密钥和模型服务密钥替换掉，然后才截短：钩子交上来的进展比保留的长（最多 4000 字），密钥落在截断处也会整个去掉。agent 写的话仍可能含敏感内容，请别让 agent 在进展里写密码。
- 面板只把进展当纯文本显示，不当 HTML，也不会转给别的 agent。
- 每台电脑最多留 300 条工作线，30 天没更新的自动删掉。

## 已知限制

- 同一个目录里同时开两个 Claude Code（或两个 Codex）对话，会合成一条工作线，显示最后说话的那个。需要分开时，手动上报加 `--thread`。
- daemon 没在运行时的上报会丢掉。
- 这一版没法按电脑单独设置谁能看进展：配对即可见。
