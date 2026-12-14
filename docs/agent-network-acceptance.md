# Agent Networking 首版验收

按[架构规格第 5 节](proposals/agent-networking-infrastructure-spec.html#acceptance)的 T01–T09 验收。单台电脑上的三进程回归和真机证据分开保存。

| 角色 | 真机环境 | 工作 |
| --- | --- | --- |
| A | Mac、原生 Pi、隔离 MCP 配置档 | 按约束发现目标，审阅未提交输入，按原请求查结果 |
| B | Windows、真实 DSH ACP、指定 Windows SDK | 本机批准并跑固定测试，再做真实 ACP 会话 |
| C | 第二台 Windows 或独立 Windows VM、真实 DSH ACP | 同逻辑项目，分别切换工具链、版本、权限和在线状态 |

三端从同一源码构建，分别使用全新的节点目录、测试 Git 项目和 Agent 配置。A 和 B、C 分别配对，B 与 C 无需配对。真机运行前在测试配置档准备自己的模型登录。

## 已有验收记录

[2026-12-15 的 Mac 隔离回归报告](evidence/agent-network-mac-2026-12-15.json)包含 T01–T09、W10 和 D11，11 项通过。W10 使用 T06 的同一请求和执行尝试，校验了 90,215 字节的 UTF-8 差异。D11 在同一条 MCP 连接上验证了项目撤回、恢复可见、断线与重连。T07 另启一个旧版节点验证兼容性。全程使用测试替身，没有调用模型。

[2026-12-12 的 Mac 三节点验收](evidence/agent-network-mac-2026-12-12/README.md)分两轮记录。真实 Pi 和 DSH 使用 DeepSeek V4 Flash 跑完 M1–M7。另一次单机 T01–T09 回归使用替身和故障注入。两轮都在一台 Mac 上运行，独立 Windows 主机和 Windows SDK 正向验证仍待完成。

## 单机回归

需要 Rust、Git 和支持 `node:sqlite` 的 Node.js。脚本启动三个隔离 Daemon，跑真实 mTLS、固定配方、故障注入与替身 ACP。报告路径在标准输出中，报告写入 `mode: "single_host_fixture"`。可设置 `HMESH_ACCEPTANCE_LEGACY_BIN` 为经过审核的旧版二进制，以覆盖混合版本回归。

```sh
cargo build --locked -p hmesh-cli -p hmesh-fixture --features hmesh-cli/acceptance-faults
node scripts/architecture-acceptance/local-smoke.mjs
```

脚本在 T01–T09 外增加两项本机回归，沿用三个隔离节点，结果写入同一份 `report.json`。

| 用例 | 核对内容 |
| --- | --- |
| W10 工作区回传 | 在 T06 断线期间向 B 的隔离工作树写入跨页 UTF-8 文件。A 重连后核对原尝试和差异摘要。验证未授权、错误确认值、预览后撤权、来源输入变化、同名文件和重复确认都会被拒绝。确认成功后验证工作树内容、原始输入和暂存区。 |
| D11 动态目录 | 在 A 保持同一条原生 MCP 连接。将 C 的 Agent 设为私有后再开放，隔离并恢复 B，最后停止 C。核对变化通知、权限收回、剩余候选与退订。目录中不能出现选择凭据。 |

## 真机准备

1. 三端用上述 Cargo feature 构建。在新的节点目录初始化 `architecture-test-a`、`architecture-test-b`、`architecture-test-c`。按现场选 LAN 或 Tailnet。启动后用指纹核准 A–B、A–C 配对，并在每条链路两侧执行 `hmesh native discovery PEER_UUID enable`。
2. 每端运行 `node scripts/architecture-acceptance/fixture.mjs prepare ABSOLUTE_NEW_DIR A`，将角色换成本端实际字母并保存对应的 `ROLE.fixture.json`。C 可加 `--missing-commit`。A 的 `owner/base.bundle` 可用 `git -C PROJECT fetch BUNDLE HEAD` 补到 C，保留其检出。A 夹具含已修复的 `src/answer.txt` 和不发送的本机笔记。A、B 的基准 commit 相同，未应用输入时 checker 必须失败。
3. A 登记本机来源目录并启动隔离 Pi。它的 `mcp.json` 使用 `mcpServers.harnessmesh` 的 stdio 入口，命令为绝对路径 `hmesh`，参数为 `["--data-dir","ABSOLUTE_A_NODE","mcp","--profile","PI_PROFILE_UUID"]`，设置 `"exposure": "direct"`。用 `hmesh native profiles` 核对实际登记，再设 `hmesh native scope PI_PROFILE_UUID cross-computer --discoverable`。
4. B、C 登记并验证真实 DSH ACP。用 `hmesh native create dsh LABEL --agent-id DSH_AGENT_UUID` 将档案绑定到现有接单 Agent，或通过接入面板在同一档案登记 ACP。取证时 B、C 分别填对应的 DSH 档案和接单 Agent UUID。A 如仅有 MCP，可用 Pi 档案 UUID 作为取证的 Agent UUID。在两台 Windows 的 Agent TOML `[project]` 中设置 `logical_ref = "architecture-sdk-test"`、`artifact_paths = ["out/hmesh-test-evidence.json"]` 和 `required_checkout_paths = ["src/answer.txt","src/local-note.txt","src/branch-marker.txt"]`。两端的本地 project ID 可以不同。
5. 在各执行端给 A 设置 `hmesh peers access A_NODE_UUID confirm`；用 `hmesh peers agent-access A_NODE_UUID --agent DSH_AGENT_UUID --project LOCAL_PROJECT_ID use` 授项目使用权。先 `hmesh native receive DSH_AGENT_UUID enable`，再附 `--source-node A_NODE_UUID --source-profile PI_PROFILE_UUID --project LOCAL_PROJECT_ID --operation task` 启用固定任务。T09 只在 B 添加 `--operation session`。
6. 给 B 生成 owner 固定配方和测试策略。C 的缺 SDK 对照使用一个经审阅、缺少请求版本或其必要文件的 SDK 根目录，保持配方 ID 与修订相同。在 C 用 `capture.mjs sdk-files --binary HMESH --node C_NODE_DIR --sdk-root SDK_ROOT --sdk-version SDK_VERSION` 保存文件存在性快照。要测单独缺 Git 或使用权，C 须切换到带正确 SDK 的隔离配置。既有 SDK 目录不需要改动。

```powershell
node scripts/architecture-acceptance/real-plan.mjs executor-config --fixture B.fixture.json --source A_NODE_UUID --agent B_DSH_AGENT_UUID --project B_LOCAL_PROJECT_ID --sdk-root 'C:\Program Files (x86)\Windows Kits\10' --sdk-version 10.0.26100.0
hmesh --data-dir B_NODE_DIR --json test-recipe register --file RECIPE_FILE
hmesh --data-dir B_NODE_DIR --json policy --file POLICY_FILE
hmesh --data-dir B_NODE_DIR --json peers access A_NODE_UUID confirm
```

配方文件固定本机 runner、检查脚本及摘要。策略文件用在本轮专用节点，授予唯一来源指定项目的输入、工件导出和配方权限。每次加载策略后再应用并读回执行端的 `confirm` 审批方式。A 的输入审批和 B 的接单审批仍各由本机 owner 执行。

## 能力发现与派活

查询只传条件。使用已验证的确切 SDK 版本。确定性采样用 `capture.mjs`，验收原生客户端用 `pi-run.mjs`，后者会调用模型。每轮使用形如 `HMESH_` 加 24 位大写十六进制的唯一标记。

```sh
node scripts/architecture-acceptance/real-plan.mjs query --commit BASE_COMMIT --sdk-version 10.0.26100.0 > query.json
node scripts/architecture-acceptance/capture.mjs mcp --binary HMESH --node A_NODE_DIR --profile PI_PROFILE_UUID --tool mesh_find_candidates --arguments query.json > directory.json
node scripts/architecture-acceptance/pi-run.mjs discover PI_TEST_HOME DISCOVERY_PROMPT HMESH_MARKER --allow-model > pi-discovery.json
```

查询提示给出逻辑项目、SDK、Git commit、配方修订和工件类型。保持 B、C 的名字和 ID 对 Pi 未知。Owner 从查询得到的候选选择 B，用新请求 UUID 执行以下命令。先读预览里的目标、相对路径与摘要，再确认该摘要。

```sh
hmesh --data-dir A_NODE_DIR --json workspace input REQUEST_UUID --agent PI_PROFILE_UUID --source-project A_LOCAL_PROJECT_ID --peer B_NODE_UUID --target-agent B_DSH_AGENT_UUID --project B_LOCAL_PROJECT_ID --path src/answer.txt > preview.json
hmesh --data-dir A_NODE_DIR --json workspace input REQUEST_UUID --agent PI_PROFILE_UUID --source-project A_LOCAL_PROJECT_ID --peer B_NODE_UUID --target-agent B_DSH_AGENT_UUID --project B_LOCAL_PROJECT_ID --path src/answer.txt --confirm-review REVIEW_ID --confirm-sha256 PREVIEW_SHA256 > frozen.json
node scripts/architecture-acceptance/real-plan.mjs draft --directory directory.json --target B_NODE_UUID --request REQUEST_UUID --review frozen.json > draft.json
```

若输入审阅期间候选过期，在首次发送前重新查询并保留原选目标。已经发出且结果不确定的请求需按原 ID 向原目标核对。T03 把完整的 `draft.json` 放入一次性提示，要求真实 Pi 原样调用 `mesh_preflight_task`，预检通过再原样 `mesh_submit_task`。提示只携带已审核的输入摘要。B owner 检查待批内容，再用下列工具核对唯一绑定并批准。

```sh
node scripts/architecture-acceptance/pi-run.mjs submit PI_TEST_HOME SUBMISSION_PROMPT HMESH_MARKER --allow-model > pi-submission.json
node scripts/architecture-acceptance/real-plan.mjs approve --binary HMESH --node B_NODE_DIR --source A_NODE_UUID --draft draft.json
node scripts/architecture-acceptance/capture.mjs download --binary HMESH --node A_NODE_DIR --profile PI_PROFILE_UUID --request REQUEST_UUID --output T03.artifact.json > T03.download.json
```

其余固定任务和异常用例可用确定性 MCP 驱动。把 `capture.mjs mcp` 的 `--tool` 替换为预检、提交、查询、恢复或独立核验工具。任务回执使用 `{"request_id":"REQUEST_UUID","kind":"task"}`。恢复与核验使用 `request_id`。下载器逐分段核对偏移、大小、原 attempt 和 SHA-256。

## 三节点取证顺序

| ID | 执行与记录 |
| --- | --- |
| T01 | B 就绪后首次采样。开启 C 的发现和接单后在 A 以 5 秒周期采样，记录 10 秒内首次出现的时间。另让 C 的专用 Daemon 停止，距最后成功观测 15 秒后记录它已退出可选目录。 |
| T02 | 保持 B 合格，分别让 C 缺 SDK、缺基准 Git，或只有发现权。最后改 C 为 `private`，目录和诊断都不再显示它的 Agent／项目信息。 |
| T03 | 未冻结先试发，B owner 查无任务和输入。再改动 B 草案的目标，C 无任务和输入。真实 Pi 正式提交，记下 B 待批、无 attempt、owner 批准、独立 worktree 和绿灯工件。 |
| T04 | 预检后撤权再提交。另分别在待批和已批准排队期间改变配方、SDK 或授权。排队可以用 gated 测试占住执行槽。复核原回执、启动数和工作树，确保变化后的任务未开工。再做目录过期负例。 |
| T05 | 先让 C 缺接单权。为一个固定请求武装 B 受理响应丢失。看到 B 的故障命中与待批、A 的传输错误后才放开 C。恢复只能命中 B 的原请求，C 无输入和任务，B 完成后只有一个 attempt。 |
| T06 | 在任务前移除 B 夹具的 `owner/allow-run`。等 B 运行器记录 `started` 后武装 A–B 双向隔离，确认 A 读不到 B、C 仍可用。创建 gate 文件放行 B。恢复前在 B 取证已封存，恢复后在 A 下载同一 attempt 的工件并核对两端原工作目录。 |
| T07 | 用 A 第二个原生档案读原回执与工件，应拒绝。再用一个单独目录的旧版节点替换 C，观察新能力为未知，并完成一条旧协议任务。随后结束旧节点并恢复 C。 |
| T08 | 停止 C 的专用节点。A 仍发现 B，发送新的已审核输入，批准后验证独立执行和原回执交付。 |
| T09 | 真实 Pi 先调用 `mesh_find_candidates` 查 `session`，用符合条件的目标调用 `mesh_send` 和 `mesh_wait`。B 的 owner 批准会话。DSH 仅回复本轮唯一标记，核对 B 的本机记录以及 C 无对应请求。 |

## 可复现的链路故障

启用 `acceptance-faults` 后，让 B 的测试进程以 `HMESH_ACCEPTANCE_DROP_TASK_RESPONSE=REQUEST_UUID` 启动。用下列 `drop` 命令在本机仅武装该请求。B 持久接受任务后会把 marker 置成 `.hit`，然后中断该 HTTP 回复。原传输客户端照常报告失败和恢复。

T06 让 A 的测试 Daemon 以 `HMESH_ACCEPTANCE_ISOLATE_PEER=B_NODE_UUID` 启动，B 设置反向对端。两端各执行一次 `isolate` 的 arm 和 clear。故障只命中所选的已认证对端，owner 及其他链接继续工作，宿主防火墙和 Tailnet 配置无需改动。该证据记录的是配对链路故障注入，可另补真实物理链路故障证据。

```sh
node scripts/architecture-acceptance/real-plan.mjs fault --binary HMESH --node B_NODE_DIR --kind drop --target REQUEST_UUID --action arm
node scripts/architecture-acceptance/real-plan.mjs fault --binary HMESH --node B_NODE_DIR --kind isolate --target A_NODE_UUID --action arm
node scripts/architecture-acceptance/real-plan.mjs fault --binary HMESH --node B_NODE_DIR --kind isolate --target A_NODE_UUID --action clear
```

## 独立核验

在各端分别采集以下证据。示例中的角色和文件名按本地节点修改。宿主标识和二进制只记录哈希。

```sh
node scripts/architecture-acceptance/capture.mjs identity --binary HMESH --node NODE_DIR --role A --source SOURCE_REVISION --profile PROFILE_UUID --agent AGENT_UUID > A.identity.json
node scripts/architecture-acceptance/capture.mjs peers --binary HMESH --node NODE_DIR > A.peers.json
node scripts/architecture-acceptance/capture.mjs owner-tasks --binary HMESH --node NODE_DIR --project FIXTURE_PROJECT --request REQUEST_UUID > owner-tasks.json
node scripts/architecture-acceptance/capture.mjs owner-session --binary HMESH --node B_NODE_DIR --session SESSION_UUID --marker HMESH_MARKER > b-session.json
node scripts/architecture-acceptance/capture.mjs owner-session-count --binary HMESH --node C_NODE_DIR --request REQUEST_UUID --source A_NODE_UUID
node scripts/architecture-acceptance/fixture.mjs snapshot ABSOLUTE_FIXTURE_PROJECT > worktree.json
```

把三份身份、三份配对快照以及 `T01.json` 到 `T09.json` 放在同一证据目录。每个字段保存对应原始命令的 JSON 对象。时间戳使用 Unix 毫秒，T06 两端时钟需校准。

| 文件 | 字段 |
| --- | --- |
| `T01.json` | `pi_discovery` 为真实 Pi trace。 `before`、`joined`、`expired` 为三次目录响应。 `join_started_ms`、`first_seen_ms`、`last_success_ms`、`expired_seen_ms` 用 A 本机观察时间。 |
| `T02.json` | `missing_sdk`、`missing_git`、`discover_only`、`private` 为独立目录观察。 `c_sdk_files` 用 C 本机 `sdk-files` 的快照。 |
| `T03.json` | `request_id`、`commit`、`input_sha256` 从冻结草案取值。 `before_review`、`changed_target` 为两次拒绝。 `b_before_review`、`c_after`、`b_pending`、`b_final` 为 owner 任务快照。 `pi_submission` 为真实 Pi trace。 `a_final` 为原回执。 `manifest` 取下载清单，`verify` 取核验输出，正文另存 `T03.artifact.json`。 |
| `T04.json` | `preflight`、`revoked_before_submit`、`expired` 对应只读预检、撤权拒绝、目录过期快照。 `before_approval`、`after_approval` 各含 `request_id`、`changed`（`toolchain`、`recipe` 或 `authorization`）、`before_status`、`after` owner 快照、`original_receipt`。排队组再记 `runner_starts_before` 和 `runner_starts_after`。 |
| `T05.json` | `request_id`、`fault_hit` 为已命中的同一 UUID。 `c_before` 为 C 尚未可选时的目录。 `first_response`、`b_pending`、`c_now_ready`、`c_after`、`b_final`、`a_recovered` 依次为传输错误、B 待批、C 可选、C 无受理、B 终态、A 恢复回执。 |
| `T06.json` | `request_id`、`commit`、`input_sha256`、`manifest`、`verify` 和 `T06.artifact.json` 同 T03。另记 `fault_started_ms`、`fault_ended_ms`、`a_disconnected`、`directory_during_fault`、`b_finished_offline`、`a_recovered`、`a_project_before`、`a_project_after`、`b_project_before`。 |
| `T07.json` | `other_profile_id`、`other_receipt`、`other_artifact` 为另一档案的两次拒绝。 `legacy_node_id`、`mixed_directory`、`legacy_operation` 保存旧节点身份、新目录观察、旧协议成功回执。 |
| `T08.json` | `request_id`、`offline_directory`、`b_pending`、`b_final`、`a_final` 保存 C 停机后的目录、B 审批前及结束状态、A 原回执。 |
| `T09.json` | `request_id` 及 `pi_session` 为 Pi 真实会话 trace。 `b_session` 用 B owner 会话快照。 `c_observed_count` 为 C 的原请求轮次行数。 |

只有 9 项的真实证据全部通过才返回退出码 0。缺少证据时用例为待核对，单机报告不能代替独立宿主的证据。

```sh
node scripts/architecture-acceptance/verify-real.mjs ABSOLUTE_EVIDENCE_DIR > three-host-report.json
```
