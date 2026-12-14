# 原生交付、回传和恢复

原生委派分成两段。接收端把工作交给明确的窗口或后台进程。发起端只根据原请求确认收取结果。任务完成和用户看到结果有各自的状态。

- [安装和解除集成包](integrations.md)
- [在 Pi、DSH 和 Codex 中操作](native-hosts.md)
- [只读监控与本机管理](local-panel.md)

## 选到唯一的目标

两台电脑完成配对，分别执行 `native discovery`。接单端执行 `native live device` 授权设备，在线插件还需本机明确执行 `native live verify SESSION_REF --allow-model`，待原生验证轮次完成后通过 `native live share` 共享具体实例。授权对象是来源节点、来源产品主配置档和接收窗口的组合。共享范围不包含同名窗口。结果正文还需要宿主允许返回和共享时启用 `--allow-result`。当前插件会关闭远程轮次的工具调用。需要访问文件和执行测试时使用原有受管任务及固定测试配方。

双方必须协商 `live-sessions-v1`。旧节点继续用原有协议。发起端通过 `mesh_live_session` 或 CLI 查询候选。接单端签发存活 60 秒的选择凭据，绑定来源授权代次、会话引用、写入实例和授权记录。会话引用指向不可变的项目、模式和客户端版本。插件每 5 秒上报状态，16 秒无有效心跳后退出候选。空闲等待不调用模型。

| 模式 | 接单端 | 前置条件 |
| --- | --- | --- |
| `live` | Pi Extension 或 DSH Web 插件 | 被明确共享的当前窗口 |
| `create` | `native live background --project PROJECT --allow-model` | 指定项目、受限 Pi CLI 新建和上报证据 |
| `resume` | 上一行追加 `--resume NATIVE_ID` | 由当前集成创建、按原 ID 完成过恢复验证，目录和原生会话文件仍一致 |
| `default` | 新建命令追加 `--default` | 先执行 `native live default PROFILE --project PROJECT`。更换默认目录撤销旧入口 |

启动后台进程时，`--return-text` 另行允许返回正文。后台与在线接收端独立运行，用户需要明确选择。Pi 的 `/mesh` 命令默认只找在线窗口。MCP 和 CLI 在 find 与 send 使用同一模式。接收端的绝对路径、原生会话 ID 和进程参数由接收端控制。

```sh
hmesh --json native live find --profile "$PROFILE" --node "$NODE" --mode live
hmesh --json native live send --profile "$PROFILE" --node "$NODE" --mode live \
  --session-ref "$REF" --selection "$SELECTION" --request-id "$REQUEST" --message "概括刚才的结论"
hmesh --json native live watch --profile "$PROFILE" --node "$NODE" "$REQUEST"
```

这里的 `$NODE` 是目标节点 UUID。`$PROFILE` 是本机发起配置档。`$REF` 和 `$SELECTION` 来自同一条有效候选。为每次新操作生成独立 UUID 作为 `$REQUEST`。发起端先持久化摘要，相同 ID 再次提交只查原结果，改换输入或目标会被拒绝。若发送时不确定接单端是否收到，通过 `get` 查询原 ID。

## 轮次和回执

```mermaid
stateDiagram-v2
    [*] --> Queued: 设备允许自动执行
    [*] --> PendingApproval: 需要审批
    PendingApproval --> Queued: 本机批准
    PendingApproval --> Revoked: 撤权
    Queued --> Revoked: 撤权
    Queued --> Claimed: 再次核对来源与窗口
    Claimed --> Queued: 用户先输入且宿主确认未投递
    Claimed --> Running: 已观察原生轮次
    Claimed --> Checking: 未确认调用
    Running --> Checking: 宿主失联
    Checking --> Completed: 原始轮次终态证据
    Running --> Stopping: 取消或撤权
    Stopping --> Revoked: 收到撤权后的终态
    Stopping --> Cancelled: 已确认取消
    Running --> Completed: 原生完成
    Completed --> Available: 获准查收
    Available --> Delivered: 原会话确认
```

- 仅凭 Process 退出、消息入队或平台消息 ID 无法标记完成。停止无法确认时保留 `stopping`。DSH 插件没有声明单轮取消能力，无法确认停止时等待原生终态。
- `native live monitor` 可看本机接单记录和发起端最后核对的状态。`native live get` 主动向原目标查询。回执和回传状态独立，发起端不会缓存远端回复副本。只读面板上的旧远端状态可能显示为待核对。
- Pi 的主动回传绑定原进程及原窗口。单次订阅最多保留 15 分钟。回写意图先持久化，只在宿主证明已处理同一事件时重取确认。无法证明时保持待核对。关掉窗口不会把结果转交给另一窗口。原生配置档 MCP 可以[订阅状态通知](mcp.md#订阅结果通知)，回复正文仍需按原请求主动查收。
- SQLite 约束同一窗口最多一个进行中的写入。宿主失联不会自动移交。使用 `native live reconcile REQUEST` 核对宿主的原始意图、轮次和终态日志。证据缺失时保留待核对。确认没有未决轮次后可用 `native live release REF` 释放，再由新实例重新登记和授权。
- 新版数据库升级到 schema 36，新增仅保存状态的订阅和事件表。先按[维护指南](local-reliability.md)备份，保留原节点目录。旧程序不得直接写入迁移后的库。

## 可复现的验收

先构建 `cargo build --locked -p hmesh-cli -p hmesh-fixture`。以下回归使用临时节点，退出后删除临时数据。浏览器用例依赖仓库的 Playwright 环境。

```sh
node --test scripts/native-hosts.test.mjs
node scripts/live-sessions-smoke.mjs
node scripts/live-recovery-smoke.mjs
# 额外等待真实的 15 分钟订阅期，不改系统时钟
node scripts/live-recovery-smoke.mjs --expire-wake
node scripts/monitor-smoke.mjs
```

以下命令会调用已配置的模型。运行前确认本机已配置 Pi DeepSeek Flash，DSH 测试需要官方端点。输出只保留请求号、轮次引用和核验结果。

```sh
node scripts/live-sessions-smoke.mjs --allow-model --idle
node scripts/live-sessions-smoke.mjs --allow-model --returns
node scripts/live-sessions-smoke.mjs --allow-model --background
node scripts/codex-pi-live-smoke.mjs --allow-model
node scripts/dsh-resume-smoke.mjs --allow-model
```

DSH 恢复测试通过测试专用的本机插件，关闭并重开独立的 DSH 进程。接收端按原生 ID 恢复后，仍需对新窗口重新试投并共享。测试核对原目录、历史随机码、未知 ID 拒绝及旧凭据失效。这个入口只验证本机恢复，远端无法要求 DSH 自动打开历史会话。

这些脚本在一台机器上验证，物理双机、Windows 宿主和其他产品的在线窗口需分别验收。Codex 的发起测试使用本地 Responses 模型夹具。只有 Pi 与 DSH 的执行侧调用真实模型。
