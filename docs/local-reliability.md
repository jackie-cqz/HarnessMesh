# 本机可靠性与接入

0.0.1 增加 schema 7。以下功能可用临时本机节点和无模型 fixture 回归，不要求第二台电脑。已有运行实例需要 owner 显式备份并重启升级；新面板不会替换旧 Daemon。

## 完成时工件快照

新封存的工件正文默认保留 30 天。执行端 owner 可以在 `node.toml` 的 `[runtime]` 设置 `artifact_retention_seconds`，重启后的设置用于后续封存。每个快照在捕获时固定期限，下载和核验在到期后停止读取正文。Daemon 定期清理到期正文，仍保留原尝试、字节数、摘要及已记录的核验。离线恢复同样使用原截止时间。对尚未记录截止时间的旧快照，常规升级保留已有正文。恢复旧备份时，从原捕获时间计算默认期限，经过 owner 的恢复核对才重新开放对端访问。

新任务成功结束、确认进程清理后，运行时读取执行前配置里的 `artifact_paths`。每个文件最多 10 MiB、最多 16 个路径、整组最多 32 MiB。文件必须解析到该任务工作目录以内；缺失、越界或超限会记录为完成时不可用。工件缺失不把执行成功改写为验收成功。

快照字节、原 attempt、执行配置摘要与成功状态在同一 SQLite 事务提交。失败不会留下已成功任务的半组快照。后续核验读取快照，项目里的同名文件被修改或删掉不影响该结果。之后新增授权路径不能给旧任务补造快照。核验接口返回断言结果，正文通过执行端 owner 单独授权的工件交付接口读取。 [工件交付授权](mcp.md#结构化任务与回执)

升级前成功任务没有快照，继续使用原来的当前文件核验，并显示 `legacy-current-file`。新记录使用 `completion-snapshot`。快照保存观察到的完成时文件，不证明文件一定由该 Harness 生成。SQLite 与本机 owner 仍是信任边界。

## 工作目录隔离与修改审阅

默认 `workspace_mode = "shared"`。同一 Daemon 中，解析到相同根目录的共享任务及受管 ACP 会话轮次互斥，覆盖不同 Agent、project ID 与目录别名。独立 worktree 仍可与原目录的会话并行执行，同一仓库的 worktree 创建与删除按仓库串行。多个 Daemon 和外部进程由项目 owner 协调。

任务在领取 attempt 时占用目录。会话在启动 ACP 或重用该进程执行提示之前占用目录，在 ACP 确认轮次结束并处理完末尾事件后释放。异常停止时需要确认受管进程树已退出。原委派回执显示等待时间和当前占用开始时间，执行端 owner 可以核对完整的占用者。等待期间可以取消，目录释放后执行端重新检查权限和目录再启动。

Daemon 意外中断时，执行中的任务标记为 `UNKNOWN`，会话轮次保留中断状态。尚未确认清理完成的目录继续保留占用。执行端 owner 可以在运行中的本机节点查询记录，核对原 Agent 和子进程均已退出后，按记录的任务与 attempt 或会话与 lease 释放目录。

```sh
hmesh --data-dir NODE --json workspace leases
hmesh --data-dir NODE --json workspace release TASK_UUID --attempt ATTEMPT_UUID --confirm-stopped
hmesh --data-dir NODE --json workspace release SESSION_UUID --attempt LEASE_UUID --confirm-stopped
```

释放操作检查已记录的进程，仍活跃或状态无法确认时保留占用。成功释放时记录 owner 的核对。等待中的请求随后按原任务或轮次身份继续检查条件。已中断请求的回执继续保留。

需要隔离时，在 Agent 配置增加：

```toml
[project]
root = "/absolute/clean/repository"
allowed_tools = ["read", "write", "edit"]
artifact_paths = ["out/health.json"]
workspace_mode = "git-worktree"
git_executable = "/absolute/git"
```

根目录必须是干净、已有 commit 的 Git 仓库根。每个 attempt 在 Node 的 `runs` 下面建立 detached worktree，原仓库工作文件不变。Mesh 的 Git 操作关闭 hooks、交互提示与外部 diff，单次有 30 秒 / 4 MiB 输出边界；超限后保留工作目录供 owner 检查。隔离是代码工作目录隔离，不是 OS 文件系统沙箱。

任务完成后保存相对于起始 commit 的二进制 diff 及 SHA-256。面板按 UTF-8 字节游标每次读取最多 64 KiB diff，显示进度并继续加载；常规轮询只返回摘要。每页核对同一修改 hash，完整 diff 也可通过 CLI 查看。应用修改是离线 owner 操作：

```sh
hmesh --data-dir NODE daemon stop
hmesh --data-dir NODE workspace show TASK_UUID
hmesh --data-dir NODE workspace apply TASK_UUID --sha256 REVIEWED_PATCH_HASH
```

应用前要求成功任务、精确 hash、无未恢复执行记录，并核对原仓库 HEAD 和干净状态。它只把修改应用到原目录及 index，不创建 commit。原目录变化、hash 不同或重复应用均拒绝。工作树保留供排查，不自动删除任务历史或未审阅修改。

## 离线备份与恢复

```sh
hmesh --data-dir NODE daemon stop
hmesh --data-dir NODE backup create --out /private/new-backup
hmesh backup check --from /private/new-backup
```

备份必须在 Node 外的新目录。操作取得同一 Daemon 排他锁，运行中实例会被拒绝，不会被偷偷停止。SQLite Backup API 生成一致性副本，执行 integrity/foreign-key 检查，并生成逐文件 SHA-256 manifest。备份保存身份私钥、owner token、配置、有效策略与数据库，因此目录只允许当前 owner 访问，不能提交或作为普通诊断包发送。源配置字段保留，避免备份旧 schema 时写入旧二进制不支持的新字段。

备份包含已有受管登录注册的本机引用文件，但不复制外部 Harness 模型凭据、项目源码、运行目录或 OS 登录注册本身。数据库里的引用和已保存 diff/快照会保留；这些外部资源需要 owner 单独保存。外部策略会捕获为备份内的 `policy.toml`。单个数据库完整性检查上限 10 GiB，其余文件上限 1 MiB。

恢复前先确认原 Node 已停止，把原目录另存为故障副本，使**原路径不存在**，然后运行：

```sh
hmesh --data-dir ORIGINAL_NODE_PATH backup restore --from /private/new-backup
```

恢复只允许 manifest 中的原路径，不覆盖现有目录，也不把配对身份克隆到另一个路径。校验完成后通过临时私有目录发布；不会启动 Daemon。先检查外部项目、可执行文件和凭据引用，再显式启动。失败备份、修改过的文件、新版不兼容 schema 都会拒绝。

恢复会升级发布副本的 schema，生成新的执行账本 ID，并要求本机核对。原备份文件保持原样。核对前即使启动 Daemon，也只提供本机状态和停止入口，界面显示「备份恢复待核对」。远端入口、发现与中继、任务调度、工作流和会话执行都要等核对完成后启用。普通 Daemon 重启沿用同一个账本和原调度行为。

在执行端本机查看恢复清单。对照备份时间点之后的变更，核对应该保留的配对、项目共享和最新策略。若已启动核对模式，先停止它。然后提交清单中的核对 ID、已复核的策略文件和每个需要保留的 peer ID。

```sh
hmesh --data-dir ORIGINAL_NODE_PATH backup review
hmesh --data-dir ORIGINAL_NODE_PATH backup resume --review-id REVIEW_ID --policy REVIEWED_POLICY.toml --keep-peer PEER_ID
hmesh --data-dir ORIGINAL_NODE_PATH daemon start
```

可重复传入 `--keep-peer`。全部配对都需要重新建立时用 `--no-peers`。未保留的配对标为已撤销，历史仍可核对。备份中的待完成配对请求会结束，共享项目会改为仅本机可用。重新确认目录后，可显式开启项目共享。Agent 与项目授权也需要在恢复后用「本机 Agent 权限」或 `hmesh peers agent-access` 重新配置。恢复会保留未结束任务、轮次和工作流的记录并标记执行待核对。重新开放节点后，这些记录不会自动执行或推进。需要重新派活时，先核对原运行的影响，再用新请求提交。已有工作区占用仍按原 attempt 核对。

对端可按原 ID 读取备份中存续的回执。已发送的请求如果账本变更且当前缺少回执，显示 `result_unconfirmed`。若执行端只返回较旧的回执，发起端也会标记待核对，并保留已确认的状态和标识。保护依赖存续的预约或回执与受支持的恢复操作。

## 队列与公平调度

已有全局 `max_concurrent_runs` / `max_queue_depth` 继续生效。队列容量包括待审批、排队和未结束执行；owner 模型验证任务同样受精确上限约束；重复原请求仍先去重，不会因满队列而变成新任务。

默认每个项目/Agent 最多一个并发、20 个未结束任务。可在 `node.toml` 中精确覆盖，并重启 Daemon 生效：

```toml
[runtime]
max_concurrent_runs = 4
max_queue_depth = 100

[runtime.project_limits.my-project]
max_concurrent_runs = 2
max_queue_depth = 30

[runtime.agent_limits."00000000-0000-0000-0000-000000000001"]
max_concurrent_runs = 2
max_queue_depth = 15
```

并发范围 1–16，容量 1–1000。共享目录互斥继续优先于更大的并发配置；并行写代码应使用独立 worktree。调度按项目最近一次实际派发轮转，并把次序保存在数据库中，重启不会丢失公平性记录。面板显示全局、项目、Agent 或共享目录等待原因。

## Agent 接入向导

在面板的 Agents 页面选择「接入 Agent」，选择产品、启动命令和已有的本机项目。可在高级设置中指定工具和工件路径。凭据只接受本地文件或环境变量**引用**。检查步骤验证引用存在/格式，不把密钥返回浏览器，不调用模型。

审阅步骤展示固定 Agent ID、配置摘要以及可选可信 peer 的精确 `agent.read` / `task.submit` grant，固定要求审批。确认登记只运行 Harness 版本探测；Agent 仍然未验证。确认丢失后复用同一登记 ID，配置相同则返回原 Agent；不同配置拒绝。

向导不会应用策略、配对新 peer 或执行模型验证。需要远端访问时，把预览中的 grant 合并进当前策略，经 owner 检查后通过 `hmesh policy --file FILE` 应用；不要直接用预览覆盖其他项目的授权。模型验证仍须 CLI 的 `--allow-model`。

## 版本化运行包与升级

压缩包使用版本和 OS/CPU 命名，manifest 绑定源码 commit、文件 hash 和数据库 schema。打包时从将要发布的 CLI 读取 schema，独立运行 `hmesh --json version` 也可查看。解压后先使用新包的 CLI 检查并做升级前备份：

```sh
/new-package/hmesh --data-dir NODE upgrade check --bundle /new-package
/new-package/hmesh --data-dir NODE upgrade prepare --bundle /new-package --backup-dir /private/pre-upgrade
```

`prepare` 要求 Daemon 离线，先校验平台/CPU、文件 allowlist/hash/schema，然后备份。它不覆盖当前二进制或自动启动服务；owner 从新版本目录启动同一 Node。回退到不支持当前数据库 schema 的发行版时，停止新进程并使用目标版本的 CLI 和与之匹配的旧备份。恢复前核对旧版本是否支持上述核对模式与调度保护。运行包未签名，校验和用于文件完整性检查。

### 维护冻结与运行包切换

在支持维护模式的 Daemon 上，本机 owner 先调用 `maintenance begin`。它停止新提交、批准、会话续接和队列调度，已有执行可继续结束或按原回执取消。待批准和仍在排队的一次性任务保留在原请求下。已受理且还在等待工作区的会话轮次也阻止停机，owner 可按原轮回执取消后再切换。若工作区退出尚未确认，先通过工作区租约核对并处理。维护状态下仍可读原记录、进展和工件。

```sh
hmesh --data-dir NODE maintenance begin
hmesh --data-dir NODE maintenance status
hmesh --data-dir NODE daemon stop
/new-package/hmesh --data-dir NODE upgrade prepare --bundle /new-package --backup-dir /private/pre-upgrade
/new-package/hmesh --data-dir NODE maintenance select --bundle /new-package --maintenance-id MAINTENANCE_ID
/new-package/hmesh --data-dir NODE daemon start
```

在 `maintenance status` 显示 `frozen` 后停止 Daemon。选包要求节点离线并通过平台、完整性、schema 和维护能力检查。启动前核对原生 MCP 配置和登录自启，明确重绑到选中的运行包。先用 `hmesh startup status` 核对登记路径和二进制，Mac 用 `launchctl print "gui/$(id -u)/dev.harnessmesh.NODE_ID"` 核对已加载登录项，Windows 用 `schtasks.exe /Query /TN dev.harnessmesh.NODE_ID /XML` 核对实际启动命令。旧入口若使用未获选的 Daemon，无法启动此节点。使用新 Daemon 的终端保持服务运行，在另一个终端核对节点 ID、持有实例锁的 Daemon PID 和实际二进制 SHA-256，以及原请求、会话和工件摘要。核对完成后使用同一个维护 ID 和实际 SHA-256 解封。

```sh
/new-package/hmesh --data-dir NODE maintenance status
/new-package/hmesh --data-dir NODE maintenance resume --maintenance-id MAINTENANCE_ID --build-sha256 SHA256
```

维护状态跨重启保留。解封后，旧的启动路径仍受选包限制。若新版无法启动，保持冻结并在离线状态选回 schema 兼容的包。跨 schema 回退走兼容备份和恢复核对，保留尚待核对的原执行证据。恢复带有维护记录的备份会重新冻结，并生成新的维护 ID。完成恢复核对后，重新选包并显式解封。

首次从不支持维护模式的 Daemon 升级时，先暂停外部调用方并让旧节点待批、排队、运行中的工作和工作流结束。在旧实例停机前用新 CLI 执行 `maintenance seal-legacy --confirm-quiescent`。该命令核对旧服务可观察的任务和会话，再持久写入旧构建不接受的启动字段。仍运行的旧进程需要由 owner 停止。之后按维护流程完成备份、选包、启动和解封。只有支持维护模式的 Daemon 可以在线协调准入和排空。

## 登录自启管理

```sh
hmesh --data-dir NODE startup plan
hmesh --data-dir NODE startup install
hmesh --data-dir NODE startup status
hmesh --data-dir NODE startup uninstall
```

`plan` 只输出配置。`install` 显式注册当前用户下次登录时启动此 Node 的 Daemon，不立即启动，不打开面板；不注册系统服务或管理员任务。Mac 使用用户 LaunchAgent，Windows 使用绑定当前用户 SID、InteractiveToken 和最低权限的任务，任务文件以带 BOM 的 UTF-16LE 保存。不会保存账户密码或环境变量密钥。启动后会按原规则处理既有已批准队列，且继续检查授权；不自动重新执行 UNKNOWN。

自启引用安装时的绝对二进制路径，安装后应保留该版本目录。升级时先卸载旧登录注册，完成升级和检查后用新 CLI 重新安装。备份不恢复外部登录注册；恢复节点后单独核对 `startup status`，不要把历史标记当作运行状态。测试不在开发者本机安装自启项。

实现依据：[Apple launchd 配置](https://developer.apple.com/library/archive/documentation/MacOSX/Conceptual/BPSystemStartup/Chapters/CreatingLaunchdJobs.html)、[Microsoft schtasks](https://learn.microsoft.com/en-us/windows-server/administration/windows-commands/schtasks-create)。

## Mac Pi 到 Windows DSH 真机验收

1. 在两台电脑使用实际登录账户与已核对的运行包。下列 CLI 命令使用各自测试节点的 `--data-dir`。记录 `maintenance status` 中的节点 ID、PID、构建 SHA-256 和 schema，以及 Pi、DSH 的版本。选用互相配对的测试节点和专用项目，保留 Windows 本机逐单确认。
2. 在 Mac 预览并确认 `hmesh agent connect-mcp pi`，重新打开原生 Pi，实际连接后用 `hmesh native profiles` 取得已登记的 `PI_PROFILE`。Mac 用 `hmesh native scope PI_PROFILE cross-computer --discoverable` 开放该配置档。Mac 对 Windows、Windows 对 Mac 分别执行 `hmesh native discovery PEER_NODE enable` 同意交换名片。
3. 在 Windows 校验目标 DSH 的 ACP 和项目，保留对应的项目共享及逐单审批。先运行 `hmesh native receive DSH_AGENT enable`，再运行 `hmesh native receive DSH_AGENT enable --source-node MAC_NODE --source-profile PI_PROFILE --project TEST_PROJECT` 绑定原生来源。指定项目与默认项目使用不同目录时，分别设置所需授权。在 Windows 用 `hmesh native discovery MAC_NODE list` 读到 Pi 的名片；Mac 原生 Pi 用 `mesh_list_agents` 取得 Windows 的节点、Agent 与项目引用。
4. 从原生 Pi 依次执行下表。每行使用自己的 `request_id`，Windows owner 在本机审阅并批准对应的一轮。记录实际执行目录的专用标记、轮次 ID 和终态。续接的两项用独立的已受管会话，各自在前一轮保留不同的上下文标记。

| 入口 | Pi 端工具参数与核对项 |
| --- | --- |
| 默认目录新建 | `mesh_send` 传 `agent`、`expected_default_project` 和测试消息，核对默认目录标记 |
| 指定项目新建 | `mesh_send` 传 `agent`、`project` 和测试消息，核对指定项目标记 |
| 按引用续接 | `mesh_send` 传原回执的 `node_id`、`session_id`，核对原会话 ID 和上下文标记 |
| 从项目查找后续接 | 用 `mesh_list_sessions` 按节点、Agent 和项目取会话引用，再用 `mesh_send` 续接，核对项目、会话 ID 和上下文标记 |

5. 给 Windows 上第二个执行 Agent 的测试项目授予同一个 `MAC_NODE` 和 `PI_PROFILE` 的 `session` 接单权。从 Mac 让 DSH 在当前轮调用这个 Agent。核对 DSH 在注入和原生 MCP 入口看到相同的本机目标，能读取本轮子任务结果。撤回第二个 Agent 的来源授权后，用新父轮重试并核对不产生子会话。
6. 重新授权后，让子 Agent 运行可等待的测试任务。Windows 断开与 Mac 的 Mesh 连接，Mac 撤回 Pi 配置档授权。核对断线期间已运行的子轮保持原状态，重连后父子轮都停止。重复送达时仍只影响原调用链。另一次让子轮等待 Windows 本机审批，取消父轮后核对迟到的审批会被拒绝。记录父请求和父轮次 ID、子会话 ID 及最终状态。

最后使用同一配置档跑规格中的未提交改动交接和断线撤权。按原请求 ID 查轮次、attempt、工件 SHA-256、撤权送达时间和可见的用量。凭据与原生私有正文保留在各自节点；验收记录只保存测试标记、披露后的结果和模型路由类别。实际运行和核对完成后再切换控制台的会话入口。 [规格验收流程](proposals/mcp-first-agent-mesh-spec.md#10-验收)

## 自动回归

普通 workspace tests 覆盖快照写失败/SQLite FULL 的回滚、迁移中断的原子性、并发容量、项目轮转、同目录互斥、80 个并发任务的单 attempt 与连续事件、实际 Git worktree/diff/应用，以及备份身份/历史恢复、篡改拒绝和自启配置转义。

浏览器脚本使用两个隔离 TLS Node 和明确的 fixture，覆盖后续文件编辑仍核验原快照、接入预览、确认丢失后幂等登记、不修改策略、不调用模型与手机端向导。现有创建/审批/恢复/撤权/核验流程继续执行。这些不是新的物理两机或真实模型验收。
