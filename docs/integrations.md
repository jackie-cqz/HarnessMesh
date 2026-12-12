# 原生集成包

每台电脑为一种产品保留一个主配置档。MCP 用这个身份发起委派，原生插件绑定当前窗口，受限后台进程创建或恢复会话，已有 ACP 接收端继续按自己的验证结果工作。每种入口都要单独验证。不同电脑之间还需配对、开放对应设备，并由接收端共享目标。

下面的命令在执行端本机运行。示例假定 Daemon 已启动，使用同一份节点数据目录。若运行多个节点，请在每条命令中指定相同的 `--data-dir`。

## 1. 检查安装和实际能力

```sh
hmesh --json integrations list
hmesh --json integrations probe pi
hmesh --json native profiles
hmesh --json native live project /absolute/path/to/project
```

`list` 只读这次构建内置的 12 份清单。清单里的 `offers` 是可验证的目标。`probe` 省略产品名时检测全部产品，在临时用户目录运行版本查询，不调用模型。它还能读取本机 Daemon 已记录的 MCP 连接、ACP 扫描和原生会话绑定。找不到产品、版本不符或缺少证据时，查看各动作的 `reason`。CLI 使用原生运行证据，在线窗口使用本机试投证据，分别显示 `verified`。已经连上 MCP 的客户端仍需验证工具调用，查看在线会话请用 `hmesh native live list`。

| 产品 ID | MCP 接入 | 本机执行入口及限制 |
| --- | --- | --- |
| `pi` | 受管编辑 | 1.4.0 Extension 绑定当前会话。受限 CLI 可验证新建与恢复，可单独启动后台接收端。 |
| `dsh` | 受管编辑 | 0.2.2-rc.5 Web 插件只绑定明确指定的在线会话。 |
| `codex` | 受管编辑 | 本机 `codex exec` 检查新建及按 ID 恢复，需要受信任的项目。 |
| `opencode` | 受管编辑 | 本机 `opencode run` 检查结构化事件、原会话 ID 和终态。 |
| `claude-code` | 受管编辑 | 本机打印模式禁用内置工具，检查成功结果和原会话 ID。 |
| `minimax` | 导入片段 | 本机 `mcode exec` 检查 `exec.result`、会话和轮次。 |
| `hermes`、`kimi` | 导入片段 | 保留已验证的 ACP。当前未启用独立后台 CLI 执行。 |
| `zcode` | 导入片段 | macOS ZCode 3.18.1 内嵌的 CLI 0.17.1 已用回环模型核对新建与恢复。桌面窗口没有发布接单能力。 |
| `qoder` | 导入片段 | macOS CLI 1.1.111 已验证导入和回读。登录后的跨会话消息与唤醒尚未验证，信箱不发布在线投递。 |
| `trae` | 导入片段 | macOS CLI 0.221.0 已用回环模型核对新建、按 ID 恢复及重复请求。桌面窗口不发布在线投递。 |
| `workbuddy` | 导入片段 | 支持本机 MCP 片段。WorkBuddy 5.9.3 捆绑的 CodeBuddy 2.165.0 仅列作组件，腾讯平台转发保持关闭。 |

## 2. 接入发起端

```sh
hmesh --json integrations install pi
hmesh --json integrations install pi --confirm "$HASH"
hmesh --json native profiles
hmesh native scope "$PROFILE" local
```

先核对预览里的程序、路径和参数，再使用这份预览返回的 `confirm`。如果已经安装且没有确认码，直接检查配置档。跨设备委派由本机所有者显式将发起端权限设为 `cross-computer`。配对和接收端授权另行检查。旧数据中如果有多个同产品配置档，先用 `hmesh agent select-native PROFILE_ID` 选择保留项。

受管编辑沿用现有的配置预览和差异确认。返回 `requires_import: true` 时，CLI 只在节点目录生成受限的启动片段。将其中的命令和参数导入原生客户端，使用其支持的配置格式。TRAE 片段采用 TOML，Hermes 的 JSON 映射可按 YAML 合并，其他片段采用 JSON。请保留自己的其他服务。打开或重启客户端后检查实际连接。片段只引用本机配置档，不能把 owner 令牌复制到客户端。

## 3. 绑定在线窗口

```sh
hmesh --json integrations plugin pi --project "$PROJECT"
hmesh --json integrations plugin pi --project "$PROJECT" --confirm "$HASH"
hmesh --json integrations plugin dsh --project "$PROJECT" --session "$DSH_SESSION"
```

项目参数使用第一步返回的 `project_id`。DSH 需要原有 Web 会话的完整标识，并使用自己的预览确认码。插件与配置写在节点的 `integrations/<产品>/` 下。插件运行在宿主进程中，会继承其本机权限。在返回的 `cwd` 中按 `launch` 数组启动宿主，Pi 使用 `-e`，DSH 使用 `web --patch`。仅写入文件不会让一个已打开的窗口自动加载插件。

默认不返回正文。需要回传时在预览和确认两次命令中使用相同参数。

- `--return-text` 允许受权结果带正文。共享端仍需按请求允许结果查看。
- Pi 可重复指定 `--return-mode notify`、`--return-mode deliver_result` 和 `--return-mode wake_origin`。默认全部关闭。正文投递还要指定 `--return-text`。唤醒可能触发额外模型调用。
- 新的授权或回传选项会使旧确认码失效。插件升级后要重新启动宿主，并核对新实例的绑定。

```sh
hmesh --json native live list
# 试投会在所选原窗口调用一次模型，等待 list 返回 verified 为 true 后再共享
hmesh native live verify "$SESSION_REF" --allow-model
hmesh --json native live list
hmesh native live share "$SESSION_REF" --source "$SOURCE_NODE" --profile "$SOURCE_PROFILE"
```

## 4. 验证后台恢复

以下两次 `run` 各调用一次本机配置的模型。请使用无敏感数据的测试项目。以本机注册路径、原生客户端登录和固定参数执行。ZCode 和 Qoder 的提示词会出现在本机进程参数中，避免放入机密。

```sh
printf '%s' '请记住代号 APPLE-830，只回复收到。' | hmesh --json integrations run pi \
  --project "$PROJECT" --request-id "$REQUEST_A" --allow-model
printf '%s' '请只回复上一轮的代号。' | hmesh --json integrations run pi \
  --project "$PROJECT" --request-id "$REQUEST_B" --resume "$SESSION" --allow-model
hmesh --json integrations target pi --project "$PROJECT" --resume "$SESSION"
hmesh --json integrations receipt pi "$REQUEST_B"
```

为两轮提供不同的 UUID，第二轮的 `SESSION` 用第一轮返回的 `session_id`。核对代号、相同的会话 ID 和不同的 `native_turn_id`。只允许恢复这个入口已创建并释放的会话。Pi 还核对会话文件内容摘要、项目目录、末条助手消息和实际条目 ID。本机检查的原生 Pi 历史保存在节点私有目录中，里面可能含正文。请保护节点目录和备份。

检查结果按客户端、版本、可执行文件、产品配置档、操作系统、集成包和动作分别绑定，时效一小时。只有经过验证的 Pi 可以启动受限后台接收端。保持与检查时相同的原生登录、程序路径和环境。新建目标要求 `create` 与 `report`，历史目标还要求 `resume`。接收端每次调用前都重新检查。远端不能指定程序、启动参数和文件路径，消息从标准输入传给已关闭工具、MCP、扩展及模板的 Pi。

```sh
# 仅设置默认目录时执行
hmesh native live default "$PROFILE" --project "$PROJECT"
# 按 ID 恢复
hmesh native live background --project "$PROJECT" --resume "$SESSION" --allow-model
```

新建目标省略 `--resume`，指定 `--default` 可将其作为默认目录入口。启动后仍需按实例授权。插件离线时，在线请求不会改投后台。

每个本机请求先写入独立记录。同一请求与输入再次运行只返回原回执摘要，正文保留在原生历史中。若收到 `needs_reconciliation`，请保留原请求 ID，通过 `integrations receipt` 和原生历史核对。无法确定的历史会话会继续阻止写入。缺少终态、新旧会话 ID 不符、超时或中途停止均不会自动创建替代会话。

## 5. WorkBuddy 的平台状态

本机 Connector 使用 MCP。平台查询需要另外预览 `hmesh --json integrations platform-status workbuddy`。核实目标地址和只读权限后，用同一命令加 `--confirm "$HASH"`，通过管道从安全凭据源向标准输入提供 OAuth 只读访问令牌。不要把令牌写在命令参数、日志或仓库中。每次显式确认只执行一次 HTTPS 状态查询，不保存凭据。

[WorkBuddy 的本地助理接口](https://open.workbuddy.cn/docs/openapi)只提供账号级在线状态。平台消息发送缺少指定原窗口和项目的约束，无法证明目标身份。因此查询返回 `target_verified=false`，平台投递保持关闭。收到消息 ID 也不构成执行完成证据。

## 6. 解除和恢复

```sh
hmesh --json integrations detach pi
hmesh --json integrations detach pi --confirm "$HASH"
```

先停止相关任务并关闭用该插件启动的宿主。确认后，Daemon 撤回身份和接收权限，按原有记录清理受管 MCP、ACP 及本次安装的文件。用户改动过的文件会留在 `pending_files`。保留自己的修改后恢复受管原件，或将改动移到其他位置，再重新预览和确认。重试只处理未完成项。手工导入到客户端的副本由客户端管理，也需要在那里移除。原生历史、回执和用户自行安装的程序会保留。

## 本地回归

`cargo test -p hmesh-cli --test integrations` 使用隔离用户目录、真实回环 Daemon 和临时配置档，检查七份手动片段的 MCP 握手、配置保护、部分失败重试、版本改变、重复请求及 Pi 的会话和权限边界。测试中的受控 CLI 不调用付费模型。真实客户端的模型验证需在各自环境显式执行。

在 macOS 上，先构建 `cargo build --locked -p hmesh-cli`。如果已安装对应 CLI，可以按产品执行以下命令。脚本在临时 HOME 中生成专用配置，结束后清理。Qoder 检查客户端能否导入并回读本机配置档。TRAE 使用本地 Responses 服务，第二轮须带上首轮历史才能找回随机码。两项检查均不代表桌面窗口能接单。

```sh
node scripts/extended-cli-smoke.mjs qoder
node scripts/extended-cli-smoke.mjs trae
```
