# 本机管理面板

页面内置在 CLI 中，无前端构建、外部字体或云服务依赖。浏览器通过本机桥接进程访问 owner mTLS API，仅监听 127.0.0.1。

## 启动与关闭

```sh
cargo +stable build --locked -p hmesh-cli
./target/debug/hmesh --data-dir "$PWD/.hmesh-v0/tailnet-darwin/node" panel
```

默认连接已有 Daemon。加 `--start-daemon` 可初始化新的空目录，并在没有 Daemon 时启动一个。已有身份、策略和凭据不会被重建。端口默认 38900，支持 `--port 38901` 或自动分配的 `--port 0`；没有对公网、局域网或 Tailnet 监听的选项。Windows 使用 `.exe` 和现有 Node 路径。

## 页面

面板默认打开「运行与进展」，按电脑和项目查看执行状态。会话行显示标题、状态、最近一条获准的回复预览和用量。可从对应工作行或「最近委派」打开原请求回执。配对电脑离线时，面板显示上次确认的状态和时间。Claude Code、Codex 等原生客户端可通过钩子或 `mesh_report` 上报进展，面板标明「自报」。 [进展上报](progress-reports.md)

「工作待办」集中放本机可处理的配对、任务与会话审批、工具授权和工件验收。「运行与进展」中的「任务记录」保留旧任务详情和原回执。「电脑与授权」管理配对、连通性、名片发现和对端使用权限。日常委派在原生 Agent 中通过 MCP 发起。

左侧导航下方按电脑列出本机接入和对端可见的 Agent。点选 Agent 可查看该实例最近的上报和已采集用量，点「返回全部进展」回到总览。远端上报沿用执行电脑的共享权限，断线或撤回共享后会在下次同步时收起内容。「高级设置」和旧版管理入口已下线。旧任务可从「任务记录」核对，独立模型、服务和诊断可用 CLI 管理。

在执行电脑的「会话共享」中，可以从已共享项目查找原生会话。先在原客户端关闭会话，再确认接管，允许 HarnessMesh 恢复原上下文并生成可授权的会话引用。只给指定配对电脑开放所需操作。待当前轮次结束后，可以在同一窗口交还原生会话，等进程释放确认后回原客户端打开。

## 接入本机 Agent

「Agent 接入」默认显示本机列表，也可切换到「配对电脑」查看对方开放的 Agent。左侧显示产品和连接状态，选中后可以在右侧查看发起委派、接收委派、验证和解除入口。已通过认证的本机 MCP 配置档会直接显示在列表中。首次登记与实际 MCP 认证绑定。面板读取已有登记，Daemon 启动时沿用扫描缓存。

接入同一产品的另一套配置时，先切换该产品使用的原生客户端配置目录，再打开「接入 Agent」。使用 `PI_CODING_AGENT_DIR` 等环境变量选择目录时，请让 Daemon 和原生客户端使用同一值，Daemon 启动后会用该目录检查接入。已有的同产品实例仍在列表中。如果当前目录已绑定，点「查看当前配置档」进入对应实例。

在本机 Agent 详情选择「解除接入」并确认，面板会从预览所列的客户端配置移除该 Agent 的 HarnessMesh MCP 条目，并收回发起和接单权限。有待处理的任务或会话时，先处理完再解除。解除后对应记录从「运行与进展」移除，原任务回执、会话和审计记录仍保存在本机。

指向当前节点的旧版 MCP 条目也会显示在「Agent 接入」。即使条目已停用、没有独立配置档，也可以在对应卡片上预览并移除。

- **发起委派**。选择产品后点「接入 HarnessMesh MCP」，审阅将写入的文件和参数，确认后面板自动验证本机 MCP 握手。握手通过即可设置委派范围。在原生客户端重新载入后，面板会单独显示客户端在线。已有配置也可以在「发起委派」中手动验证。跨电脑发现需要两端启用配对名片发现，并允许来源 Agent 显示自己的名片。
- **接收委派**。在同一详情页选择已有项目目录或添加目录，检查 ACP 并登记。接单设置按「检查 ACP → 验证运行 → 开启接单」显示当前步骤。缺少独立适配器时可以安装推荐版本。显式完成「验证运行」后开启接单，再从名单选来源 Agent、项目和操作。配对电脑仍须按其现有审批模式处理请求。未接 MCP 的 ACP Agent 也可单独接单。

模型验证会调用模型。接入检查、配置预览和 ACP 握手均为本机检查。选择某个 Agent 时只检查它。全量扫描用 `hmesh agent scan`，手动绑定用 `hmesh agent bind-profile`。 [CLI 接入状态](mcp.md#查看本机接入状态)

## 安装 ACP 适配器

![在「接入 Agent」选择产品，查看本机检测或安装状态](images/agent-onboarding.png)

在运行 Agent 的电脑打开面板，进入「Agent 接入 → 接入 Agent」。选择产品并展开「接收委派」，面板检查该产品的 ACP 入口。缺少时可以点「安装推荐 ACP 适配器」，确认后使用本机 Node.js 和 npm 下载。推荐版本以界面显示为准。

- Pi：装的是适配器 `pi-acp`，它会启动本机的 `pi`，所以要先装好 Pi 本体（`npm install -g @earendil-works/pi-coding-agent`，0.81 或更新）。
- DeepSeek Harness：需要 Node.js 24.9 或更新版本，装好后约 1.4 GB，下载要几分钟。PATH 上第一个 `node` 版本不够时，会在 PATH 其余位置和 nvm、fnm、Volta、asdf、mise、Homebrew、Pi 自带的 Node.js 目录里找一个够新的来安装和运行，并在登记时写入 `adapter.node_executable`。都不够新时会提示需要的版本和找到的最高版本。

安装目录为节点数据目录下的 `agent-runtimes/<类型>/<版本>`。在「接收委派」选择已有的本机项目或添加目录，完成 ACP 检查与登记。安装与登记无需发送模型请求。独立模型服务可用 `hmesh agent service` 管理。

CLI 可在已初始化的节点数据目录下运行 `hmesh agent install codex`、`claude-code`、`pi` 或 `dsh`。命令会输出可用于登记的路径。`hmesh agent detect` 同时查找 PATH 上的命令和当前节点已安装的推荐版本。

这里能选的 agent、要找的命令、推荐版本和启动参数都来自 agent 目录 [`crates/hmesh-core/src/agents.rs`](../crates/hmesh-core/src/agents.rs)，检测、一键安装、接入对话框和 CLI 读的是同一张表。接入一种新的 ACP agent，在表里加一行（写法见文件开头），再在两份 README 的 agent 表里各加一行（有测试检查）；它在配对电脑上显示为通用 ACP，具体类型另经 `/hmesh/v1/agents/kinds` 告知新版本电脑。

## 会话

会话管理已迁到原生 Agent。「运行与进展」显示会话摘要和原请求回执。以下会话界面说明供核对旧版本，CLI 命令仍可使用。

侧栏按电脑列出会话，本机的会话再按项目分组。标题前的图标标明 Agent 产品，悬停可查看实例名。右侧显示选中会话的消息、思考、工具调用、计划和权限请求。左上角 HarnessMesh 标识旁的太阳和月亮可以切换浅色与深色，浏览器会记住选择。

- 开新会话时，输入框下方显示 Agent 和执行电脑。点这里进入「Agents」，也可直接到「Agents」按本机或配对电脑筛选，点目标卡片上的「开会话」。返回输入框后可切换项目。不选项目时使用 Agent 的默认目录，发送第一条消息会调用模型。目标电脑离线时，草稿会保留到重新连接。
- 权限请求：会话是你打开的，就在这里点「允许一次」或「拒绝」；agent 打开的会话按执行端设置自动允许或等那台电脑的主人回答，页面上会写明。pi-acp 本身不转发 ACP 的 MCP 服务：本机装了 `pi-mcp-adapter` 时，HarnessMesh 会用它的 `--mcp-config` 把本次会话的 `hmesh mcp` 交给 Pi，Pi 会话里可以按 HarnessMesh 的规则调用其他 Agent；没装时不可用。Pi 内置的读写和命令不经过 ACP 权限，HarnessMesh 不会为它弹审批，面板会在会话顶部写明。被取消的一轮在重新载入后可能被 Agent 重试，面板会在「本轮已停止」下提示。
- 「停止本轮」发 ACP `session/cancel`，会话保留；如果 agent 10 秒内没有响应停止（例如它的子进程已经退出但连接还在），HarnessMesh 会结束这次 agent 进程，把这一轮标为中断，之后可以接着发消息。「关闭会话」停掉 agent 进程，不能再继续。
- 每一轮都有时间预算：默认 30 分钟，超时先取消这一轮、10 秒内停不下来就结束 agent 进程，回合记为「超过时间预算」，不会一直占着「进行中」。开发或测试可以用环境变量 `HMESH_TURN_BUDGET_SECONDS` 调整（最小 5 秒）。
- 别的电脑在 `confirm` 模式下打开的会话显示「等待批准」，在这里批准或拒绝；侧栏「会话」旁的数字是等你处理的会话数。
- agent 通过 `hmesh mcp` 打开的子会话也在列表里，标出调用者和调用链。
- 输入框里按 Enter 发送，按 Shift + Enter 换行。可以在当前轮运行时先写下一条，结束后再发送。切换会话时，未发送的文字会保留在各自的会话里，直到刷新或关闭面板。
- 输入框下面是 agent 报上来的会话设置（模型、模式、思考强度）：新会话发第一条消息前就能选（用的是这个 agent 上次报的选项），会话里两轮之间可以切，切换会记在对话里。只有打开会话的电脑能改。
- 在新会话或已有会话中输入 `/`，可查看当前 Agent 支持的命令、说明和参数提示。继续输入可筛选，方向键或鼠标可选择。首次查看会启动该会话的 Agent，远端要求审批时会先等待批准。查看清单和选择模型都不发送聊天消息。
- Pi 输入 `/model`、OpenCode 输入 `/models` 可选当前会话的模型。选择 `/compact` 后可发送执行，Pi 也接受压缩说明。压缩由该 Agent 在原会话中执行，生成摘要可能使用模型额度。切换 Agent、项目或会话时以新会话的清单为准。
- CLI 用 `hmesh session commands <会话 ID>` 查看原生命令和模型选项，用 `hmesh session command <会话 ID> compact` 执行原生命令。Pi 可附加 `--arguments '保留未完成事项'`。切换模型使用 `hmesh session config <会话 ID> model <选项值>`。
- 开发时，在本机安装好 `pi`、`pi-acp` 和 `opencode` 后，运行 `npm run test:real-agent-commands` 可验证两个真实适配器。脚本使用临时配置和本机模型替身，核对自定义命令、模型切换、原生压缩，以及下一轮收到的摘要。
- 「Agents」页每个本机 agent 有「模型服务」：用它自己的登录、API key 或自定义地址，以及默认模型和额外环境变量。key 只存在这台电脑上，保存后不再显示，只给末 4 位；配对电脑只看到「已配置」。CLI 对应 `hmesh agent service <agent> --mode … --api-key-stdin` 和 `hmesh session config <session> <setting> <value>`；额外变量用 `--env NAME`，值取自这条命令自己的同名环境变量，不出现在命令行和 shell 历史里（`--keep-env NAME` 保留已存的值，`--clear-env` 全部删除）。
- Pi、OpenCode、DSH、Kimi Code CLI 和 MiniMax Code 的自定义地址支持模型列表（每行一个，最多 100 个）。可以填默认模型，也可以用列表第一项。CLI 使用可重复的 `--model NAME` 或 `--clear-models`。OpenCode 的自定义端点经本机 Daemon 转发，进程只收到转发令牌。
- 「测试连接」（CLI 加 `--test`）用弹窗里正在填的内容测试，key 没重新输入就用已存的：先问服务商要模型列表，不花 token，能列出来就可以一键填入「可切换的模型」（合起来超过 100 个时不提供一键填入，需要手动挑）；列不出来才用默认模型发一次很小的请求。有的服务列模型时不检查 key，所以「列出了 N 个模型」只说明地址能连上，key 是否有效要等第一轮对话或小请求才知道。自行登录的连接，以及 Pi、OpenCode 和通用 ACP 的单独 Key，在 Agent 内实际发消息验证。
- 弹窗顶部会说明这个 agent **自己**配好了没有（打开弹窗时检测一次，也可以点「重新检测」；CLI 是 `hmesh agent service <agent> --check`）：比如「检测到 Claude 订阅（max 套餐），you@example.com」「已存的凭据：OpenCode (api)」「4 个服务商、29 个模型」，或者「没检测到它自己的登录」并提示怎么登录。配好了就不用在这里填 key；想让它单独用别的 key 或服务，直接选「单独给它一个 key」或「自定义地址」重新配置，选回「用它自己的登录」就恢复。Agents 页的卡片也会写「用它自己的登录（已配好）」或「单独配置」；配对电脑只看到配没配好，看不到登录方式和账号。
- 「自定义地址」先选网关使用的接口协议。预设只展示提供该协议地址的服务商，也可以手填含端口的基础地址，例如 `http://127.0.0.1:8080/v1`。回环地址指运行 Agent 的那台电脑。CLI 使用 `--protocol openai-chat|anthropic-messages|openai-responses`，配合 `--base-url <地址>` 或 `--preset <id>`。
- 勾选「key 从本机环境变量读取」后只填变量名（CLI `--api-key-env NAME`）：key 不存进 HarnessMesh，启动 agent 时从这台电脑运行 HarnessMesh 的环境里读，选了预设会自动填上常用的变量名。

### 项目和 Agent 已有的会话

- 本机的会话按「电脑 → 项目 → 会话」分组。每个登记 agent 的目录自动是一个项目。
- 「添加项目」先选文件夹：点「选择文件夹…」会弹出这台电脑自带的文件夹选择框（macOS 用系统的「选取文件夹」，Windows 用 PowerShell 的文件夹对话框，Linux 用 zenity 或 kdialog）。选好后，对话框列出本机每个 agent 在这个文件夹里已有的会话；点「添加为项目」加进侧栏，或者直接点某个会话：会先把文件夹加成项目，再接着这个会话聊。已经是项目的文件夹显示「打开项目」。
- 选择框由本机面板服务弹出（面板只在 127.0.0.1 上监听，所以它和浏览器在同一台电脑上），daemon 不弹窗，配对电脑也触发不了。同一时间只开一个，10 分钟没选会自动关掉。万一被其他窗口挡住，面板会提示去其他窗口后面找。弹不出来时（比如 Linux 没装 zenity/kdialog，或者没有桌面），可以直接填文件夹的完整路径再点「查看」；也可以展开「Agent 用过的文件夹」，从各 agent 的历史里点一个。`HMESH_FOLDER_PICKER` 可以换成别的程序：它打印选中的文件夹的完整路径，什么都不打印表示取消。
- 展开一个项目，除了 HarnessMesh 开的会话，还会列出 agent 自己在这个文件夹里已有的会话（支持 ACP `session/list` 的 agent，如 Claude Code、Codex、OpenCode、Pi）。展开时现读，30 秒内复用；HarnessMesh 不读取、不复制、不改写 agent 自己的会话文件。不支持列出的 agent 显示一行说明。会话很多的 agent（例如 Pi 读上千个本地会话）一次可能要十几秒，最多等约 25 秒；超时会说明原因，并继续显示上次读到的列表。
- 点一条旧会话就接上它：agent 用 `session/load` 回放之前的对话，接上成功后面板把这份记录一次存下来，然后像普通会话一样接着聊。只在第一次接上时保留回放，之后进程重启不会重复；接上失败或中途停止时不存半份，下次接上再完整存。agent 还在启动时发的消息会先存着，接上后显示在历史后面；这时关掉会话或重启 HarnessMesh，消息也会保留。只支持 `session/resume` 的 agent 能接着聊，但不显示之前的记录。**如果终端里还开着同一个会话，先关掉它**，避免两边同时写。
- 本机任意 agent 都能在任意已添加的项目里开新会话；配对电脑的 agent 只能在它的主人共享的项目里开会话（项目菜单里的「共享给配对的电脑」，默认不共享）。共享后，对方的 agent 能按它的工具白名单读写这个文件夹。
- 项目菜单：改名、置顶、上移、下移、隐藏、共享、移除（只限自己添加的；agent 的目录只能隐藏）。会话菜单：改名、置顶、隐藏。改名只改这台电脑上显示的名字，不改 agent 里的标题。侧栏顶部可按标题搜索；底部开关可以显示已隐藏的项目和会话。隐藏的项目不会出现在新会话的项目选择里，共享的项目隐藏后配对电脑也看不到它。
- 旧会话只在本机面板列出，不会发给配对的电脑。

![侧栏按项目分组；点开 Agent 里之前的会话，回放之前的记录后接着聊](images/projects-continued.png)

![添加项目：选一个文件夹，看本机各个 Agent 在里面的会话，再加成项目或直接接着聊](images/projects-add.png)

![另一台电脑开新会话时，可以选这台电脑共享的项目](images/projects-shared-picker.png)

页面用长轮询跟随当前会话（每次最多 10 秒），切换会话或离开页面就停止。

完整访问链接带本次随机令牌，仅供本机 owner。浏览器清除地址栏 fragment，并在当前标签页 sessionStorage 保留访问令牌；新标签页需重新打开完整链接。不要转发或公开记录启动链接。`--json` 输出启动 URL、面板 PID 和本次拥有的 Daemon PID，集成工具应使用私有日志。

顶部关闭按钮或 Ctrl+C 正常关闭面板，只停止它启动的 Daemon，复用的已有 Daemon 保持运行。启动和停止均核对进程身份；端口占用在初始化/启动前报错。旧 Daemon 仍可打开兼容或只读面板，不会因缺少新功能而被替换。异常硬杀或断电不提供相同的正常关闭保证。

## 各 Agent 可选的协议

相同类型的两个 Agent 也可以分别保存自己的 Key、地址和模型。配对电脑上的 Agent 由那台电脑的主人管理。

| Agent | 「单独给它一个 key」的用途 | 「自定义地址」的协议 |
| --- | --- | --- |
| DSH | DeepSeek 官方 API | OpenAI Chat Completions、OpenAI Responses、Anthropic Messages |
| Pi | 选择 DeepSeek、OpenAI 或 Anthropic 的官方模型，填写 `服务商/模型`，如 `deepseek/deepseek-v4-pro` | 同上 |
| OpenCode | OpenCode 官方服务 | 同上 |
| Kimi Code CLI | Moonshot 国际站开放平台 API Key，填写该服务的模型 ID | OpenAI Chat Completions、OpenAI Responses、Anthropic Messages |
| MiniMax Code | MiniMax 国际站 API，填写该服务的模型 ID | 同上 |
| Claude Code | Anthropic | Anthropic Messages |
| Codex | OpenAI | OpenAI Responses |
| 其他 ACP Agent | 按其文档填写它读取 Key 的环境变量名，CLI 使用 `--key-variable NAME` | 地址及格式按该 Agent 自己的配置设置 |

协议由服务商的 API 决定。例如，同一个 DeepSeek 模型可能通过网关提供 Chat Completions，也可能提供 Anthropic Messages。模型名按网关登记的 ID 填写。

Pi 的独立模型配置沿用本机的提示模板、技能、扩展和主题目录，以及相应的启用或排除设置。通过 Pi 软件包安装的资源仍由原安装管理。OpenCode 的官方 Key 模式可留空默认模型，也可以填写 `opencode/<模型 ID>`。

## Kimi Code CLI 和 MiniMax Code

在执行任务的电脑上安装官方 CLI。选「用它自己的登录」时，先在 `kimi` 内输入 `/login`，或运行 `mcode login` 登录 MiniMax（国际站使用 `mcode login --region global`）。选「自定义地址」时，为这个 Agent 填写服务地址、协议、Key 和模型 ID。Kimi Code 会员可以沿用 CLI 的登录；国内开放平台的 Key 请在「自定义地址」选择对应的国内站预设。[Kimi Code 安装指南](https://www.kimi.com/code/docs/kimi-code-cli/guides/getting-started.html) · [MiniMax Code 安装指南](https://github.com/MiniMax-AI/minimax-code#quick-start)

在「Agent 接入 → 接入 Agent」选择对应产品，再选择项目并登记。HarnessMesh 会以 `kimi acp` 或 `mcode acp` 启动它。新会话中输入 `/` 即可查看这个项目里 Agent 公布的命令。当 Agent 通过 ACP 提供可选模型时，也可以在会话中切换模型。[Kimi ACP 文档](https://www.kimi.com/code/docs/kimi-code-cli/reference/kimi-acp.html) · [MiniMax ACP 命令](https://github.com/MiniMax-AI/minimax-code/blob/main/docs/tui-capabilities.md#acp-skill-commands)

MiniMax Code 0.8.1 默认使用 `Auto` 权限模式。在会话设置中可将 `Permission mode` 切为 `Ask`。MiniMax 在这两种模式下都可能直接允许项目内的写入。它向客户端请求许可时，HarnessMesh 会转给该会话的审批人。

开发时，安装好两款 CLI 后，可运行 `npm run test:provider-protocols -- kimi minimax`，用本机模型替身验证命令发现、模型切换、三种协议的鉴权与流式回复，以及一次性任务使用登记的默认模型。

## DeepSeek Harness（DSH）

1. 在执行 Agent 的电脑上安装 Node.js 24.9 或更新版本，然后在面板里点「安装推荐版本」，或运行 `npm install -g @deepseek-ai/dsh@0.2.2-rc.5`。可用 `hmesh agent detect` 检查 HarnessMesh 能否找到 `dsh`。
2. 在面板「Agent 接入 → 接入 Agent」选择「DeepSeek Harness (DSH)」，选择默认工作项目，预览后登记。执行端以 `dsh --profile acp` 启动。旧 headless 登记可用 `hmesh agent update <原 Agent ID> --config <ACP 配置文件>` 保留原 ID。
3. 在 HarnessMesh「Agents → 这个 Agent 的模型服务」选择「单独给它一个 key」连接 DeepSeek 官方服务。使用网关时，选「自定义地址」，填写协议、地址、Key 和网关的模型 ID。选「用它自己的登录」会沿用 DSH 的本机账号和模型设置。[官方模型设置指南](https://github.com/deepseek-ai/deepseek-harness/blob/dsh-v0.2.2-rc.5/docs/user/guide/providers.zh.md)
4. 在「会话 → 新会话」选择刚登记的 Agent。输入 `/` 可查看可用操作，有模型选项时可用面板快捷方式 `/model` 切换。模型和推理强度均取自当前 DSH 会话。`/compact` 不在此版本的官方 ACP 接口中。执行进程重启后，下一轮会通过 `session/resume` 继续已有的 DSH 会话，历史消息由 HarnessMesh 展示。[官方 ACP 协议](https://github.com/deepseek-ai/deepseek-harness/blob/dsh-v0.2.2-rc.5/packages/acp/acp/README.md#protocol-contract)

本地回归使用 `cargo build --locked -p hmesh-cli` 与 `npm run test:real-dsh`。脚本用隔离的 DSH 配置和本机模型服务替身，验证模型切换、取消，以及 Daemon 重启后下一轮是否带上首轮问答。安装好 Pi、OpenCode 和 DSH 后，可运行 `npm run test:provider-protocols` 验证各 Agent 的 Key、真实推理请求格式和回复。

从自定义地址切回「用它自己的登录」时，如果 DSH 原生配置里没有旧会话使用的服务商，可以新开会话使用原生服务。切回之前的自定义配置，可继续原来的会话。

## 运行版本与兼容模式

面板在只读、兼容模式或需要升级时显示 CLI 与 Daemon 的版本、PID、schema 和功能能力。旧 Daemon 的版本未知时按实际显示。面板通过 `/api/runtime` 读取白名单摘要。

- `full`：支持基础任务工作流、`task-preflight-v1` 和开发工作流。
- `compatible`：支持基础任务工作流和预检，可用任务管理；缺失的开发功能单独停用。
- `read_only`：缺少基础任务工作流或预检能力，保留基本读取和关闭本次面板；提交、审批及其他写操作同时在服务器端拦截。

能力会重新读取，Daemon 被 owner 更换或重启后不沿用旧的写权限判断。暂时失联也进入只读模式，但不据此认定需要升级。已知旧版本会显示手工步骤：先处理未结束任务，用旧版本 CLI 正常停止并备份，检查新运行包，再显式启动同一节点并核对登录自启引用。面板不会执行这些步骤，也不会停止、迁移或升级既有 Daemon。

项目协作使用已有 schema 9，没有新增数据库迁移。要使用项目发现、版本预检和远端 diff，发起端与执行端都需运行支持 `project-collaboration-v1` 的 Daemon。

## 任务工作流

- **新建任务**：选择本机或已信任节点、对本机可见且验证通过的 Agent、所属项目与目标，可选填写待验收的相对工件路径，多个路径用逗号分隔。默认 600 秒 / 16 MiB 输出，可按核心边界调整。输出字节不是 token 或费用预算。先预检再审阅，提交时服务器重新检查；执行端在 `confirm` 模式下需要本机批准，`auto` 模式下可直接开始。开始后可能调用模型并产生费用。
- **审批与执行**：审阅完整请求、目标 Agent、项目、工件和预检结果，再批准或拒绝。面板服务器在批准前重新读取原任务的预检，未通过时不派发批准；旧任务没有工件契约也执行这项检查。支持取消任务、查看 attempt 与执行状态、按 seq 补读事件、归档本机终态事件。
- **原请求恢复**：发送前生成并保留稳定 UUID。丢失确认后冻结原草稿；显式恢复使用本机已持久化的原 envelope，不接受新的目标或限额，不自动换 ID 重试。已有任务保持同一 task/attempt，未到达的原请求仍按原审批要求入队。放弃本地草稿不会取消服务端任务，无法保留草稿时不会发送。
- **工件核验**：成功任务可选择执行端 owner 已授权的相对路径，填写包含 1–16 个字段、最多 8192 字节的预期 JSON。显示字段断言、SHA-256、attempt 和配置摘要。核验失败不改写执行成功，也不调用模型。schema 7 新任务读取完成时快照，历史任务明确标记为当前文件。

执行状态和工件验收状态分开展示：`SUCCEEDED` 仅表示执行成功，仍可能是待验收、核验失败、核验状态未知或未设置工件验收。任务列表可筛选待验收和需处理记录；远端结果注明最近观察时间与缓存身份。打开的详情在执行终态后继续读取后续核验结果，编辑核验表单时保留内容和选择，不用后台刷新覆盖输入。

## 从项目和会话发起任务

在原生 Agent 中通过 MCP 选择目标电脑、Agent 和项目后发起委派。Git 版本、工作区和工件验收随原请求记录，执行后可从面板核对回执。 [MCP 委派](mcp.md)

「工作待办」集中显示本机能处理的审批、工具授权和工件验收。「运行与进展」显示远端执行状态、等待原因和最后一次确认时间。恢复连接后可通过「最近委派」刷新原记录。旧任务的未确认提交可用 `hmesh task recover <请求 ID>` 核对。

## 执行前预检与工件契约

预检检查当前 Agent 支持/验证、项目和引用有效性、来源信任、任务权限、审批要求以及所需工件声明，并展示通过项、阻塞项、配置摘要和观察时间。预检不创建任务、不预留请求、不修改授权，也不调用模型。修改表单会使原预检失效；确认期间配置变化仍可能阻止提交或审批。

可选 `expected_artifacts` 是对任务的限制，要求指定路径已在执行端 owner 的 `artifact_paths` 中。它不会新增文件授权；执行端须保留原声明并显式补充需要的路径。协议要求 1–16 个不重复的可移植相对路径，拒绝绝对路径、越界和平台专用写法。面板未选择工件时发送空选择，桥接层转为省略契约；核心协议中的显式空契约仍无效。

带契约的任务在提交、批准和执行时检查声明，执行器还检查该 attempt 实际捕获的配置。完成快照使用该执行配置，之后追加声明不能给旧任务补造快照。带 JSON 核验的任务模板会把相应工件路径冻结为任务的 `expected_artifacts`。

原发起节点和执行端都需要支持 `task-preflight-v1`。旧远端缺少接口、失联或检查无法完成时显示未检/不可用，不当作通过。预检明确阻断时不会提交任务，草稿仍可编辑；实际提交结果不确定时继续保留原 UUID 和恢复入口，不换 ID 重试。

在「进展 → 最近委派」打开旧回执。执行端确认因审批到期或执行条件变化在启动前停止时，点「重新预检」可打开沿用原目标和约束的新草稿。原任务和原请求 ID 保留。若原任务带冻结 Git 输入，先用草稿中的新请求 ID 重新确认输入清单。预检和审阅通过后，可提交给执行端 owner 重新审批。

固定测试的任务详情和原回执分别显示进程退出与工件封存。工件处于封存失败、封存中断或暂无法写入证据时，仍可查看已观察到的退出码和原 attempt。已封存的任务可用原回执检查工件正文及核验结果。

CLI 可重复使用 `--artifact` 声明契约；有契约的发送会先预检，失败时不提交：

```sh
hmesh --data-dir NODE task send AGENT_UUID --peer PEER_UUID --project PROJECT \
  --artifact out/health.json --artifact out/result.json --prompt '具体任务'
hmesh --data-dir NODE task preflight TASK_UUID
```

`task preflight TASK_UUID` 只读检查原任务及当前执行条件，不重新提交任务或调用模型。

## 审批待办与跨机交接

「工作待办」旁的数字汇总需要本机处理的任务审批、会话审批、工具授权和配对申请。会话页以外各页顶部的审批提示和浏览器标题单独显示本机待审批任务数。任务详情区分本机审批与等待指定执行端审批；复制的固定任务交接说明包含节点、任务、Agent、项目、工件、限额和执行端本机命令，不包含面板访问链接或凭据。执行端 owner 仍须审阅并在自己的电脑上决定是否批准；交接不授权远程批准，也不修改策略。

发出任务列表来自持久化的最近观察缓存，标有“发出 · 缓存”；详情实时查询执行端。schema 6 起保存最近一次成功读取的观察时间，升级前没有时间的旧缓存保持未知。失联会显示错误码、trace 和可用缓存，历史成功不代表远端当前在线。

一次读取一页事件，补读保留 seq 游标；单次打开最多显示 2000 条。更大回放使用 `hmesh task events/watch`。归档是同库逻辑归档，不删除历史或缩减文件大小。

## 节点、Agent 与服务

「配对节点」页分开显示配对申请和已配对的电脑。点「配对新电脑」后，直连网络优先显示附近的电脑；展开「其他配对方式」可按地址配对或使用配对码。在「粘贴对方的码」发出申请（也接受对方 `hmesh pair show` 打印的中继配对码 `hmesh-relay://…`，经对方的中继配对），或在「本机配对码」复制自己的码给对方。CLI 也可以用 `hmesh pair show` 读取 `pair_code`。发起方的弹窗会显示 6 位校验码。对方在「配对节点」或「工作待办」打开申请，核对并输入校验码后批准。发起方自动更新配对结果。等待中的申请可以取消，被拒绝或过期的申请可以重发。已配对的电脑下可查看连接、信任状态，以及对本机可见或可运行的 Agent。每张已配对电脑的卡片上有一行「地址」：对方告诉本机的地址（名片地址和主机名），以及本机手动填的地址（标「手动」）。点「改地址」在卡片里直接改：多个地址用空格隔开，写成 `主机名:端口` 或 `IP:端口`，留空保存就清除；手动地址只保存在这台电脑上，前面的地址连不上时再试。卡片上还有一行「上次连上：5分钟前，经 局域网」：本机最后一次连上它的时间，和那条地址是什么（经中继的、手动填的、主机名、本机回环、Tailscale 地址（本机自己也在 Tailscale 上时，100.64/10 和 fd7a:115c:a1e0::/48 的地址才这样标：运营商级 NAT 的局域网也用 100.64/10），其余算局域网）。连不上时卡片标「不可达」，并用中文说一句卡在哪：连不到它的端口（多半是防火墙或网络隔离挡住了）、主机名解析不出来、那个地址上是另一台电脑、在局域网里也没找到它、中继没有接通它；它开着却不再接受这台电脑时，提示它那边可能撤销了配对。配对弹窗里连不上时也是这几句，开头是「连不上这台电脑：确认它开着 HarnessMesh，并且两台电脑的网络互通。」。

在「电脑与授权」的对端卡片点「解除配对」，确认后该电脑会移出已配对列表，本机收回它的访问权限并关闭它在本机打开的会话。本机历史记录继续保留。恢复协作需要重新配对。CLI 对应命令为 `hmesh pair revoke <节点 ID>`。

在「配对节点」的对端卡片打开「本机 Agent 权限」，为该电脑选择 Agent、项目和私有／可发现／可使用。可从弹窗核对权限来源、当前有效性及失效原因。「发到本机的请求」显示审批模式，点「设为自动开始」或「设为本机确认」可切换。设置用于该电脑已获使用权的新请求。显式要求审批的任务和已有待审批项继续在「工作待办」处理。

局域网直连（`hmesh setup --network direct`）时，「配对节点」页顶部「这台电脑」卡片标出网络（局域网直连，认了 Tailscale 时是「局域网直连 · Tailscale」）。这台电脑监听所有网卡、但现在所在的网络还没认过时，卡片下面显示「这台电脑现在的网络还没认过：别的电脑连不进来。」，带着那个网络的网段和网卡，点「信任这个网络」就认下它（网关硬件地址由 daemon 自己填），不用重启。读不到那个网络路由器的硬件地址时，信任前就提示「信任后只按网段认」，信任后卡片下面一直写着「只按网段认：同网段的别的网络也会被当成认过。」；记了路由器、但现在核对不了的，写「暂时只按网段认」。打开配对弹窗会启用 10 分钟的配对窗口。倒计时结束后可以手动续开。窗口开着时，接受连入的电脑显示 6 位口令和剩余次数；直连电脑（包括仅 MCP 模式的）的弹窗顶部列出「附近的电脑」，每 3 秒刷新：选中一台，点「用口令配对」，输入它屏幕上的口令就配好，不用批准。没列出来的（在另一个网段，或者 Wi-Fi 挡住了查找），展开「其他配对方式」，在「按地址配对」填它的 IP 或主机名（不是 39880 端口时带上端口）和口令，一样配好；填的地址和对方名片上的不同时，记成它的手动地址。用过或错满 3 次的口令会注明，点「换一个口令」换新的，配对码一直能用。弹窗开着时每 3 秒和 daemon 同步一次，关上就停。仅 MCP 模式（`hmesh setup --mcp-only`）的电脑从本机粘贴对方的配对码发起申请，在对方的节点列表标为「只调用」。

本机 Agent 的退役、恢复和重新验证可用 CLI 管理。租约、受管进程、HTTP 健康、发布服务和隧道也可通过 CLI 查看与操作。「运行与进展」展示实际采集的 Token、缓存与费用。

Agent 登记可通过接入向导完成，凭据只接受本机引用并提供精确授权预览。模型验证、通用策略修改与服务发布可通过 CLI 管理。面板没有任意命令、任意 API 代理或配置文件编辑入口。

## 访问与升级边界

owner token、私钥与模型凭据留在 Rust 进程，不发送到浏览器。每次启动生成独立浏览器令牌；API 要求精确 Host，写请求还要求同源 Origin。生命周期操作只接受空 JSON；任务/核验使用拒绝未知字段的类型化请求。页面无跨站 CORS 放行，禁止 frame 嵌入，响应不缓存，远端文本只通过 textContent 渲染。服务只返回摘要，不发送进程环境、参数或原始诊断。

远端工件核验只允许原任务发起节点，要求当前信任与该项目/Agent 的 task.submit grant 有效，并继续受执行端 artifact_paths 约束。返回路径列表、hash 和断言，不返回文件正文；不会扩大文件 allowlist。撤销授权后拒绝核验。支持核验转发接口的版本可由原发起端经正常配对 mTLS 请求；缺少接口的旧版仍由执行端 owner 本机核验，再读取已发布结果。

升级 schema 7 前用离线备份命令保存节点身份、配置和数据库；旧二进制拒绝打开新版数据库。面板不会偷偷迁移旧运行实例。它是本机 owner 的部分管理入口，不是多用户系统或 OS 用户隔离。

## 回归与运行包

普通 `cargo test --locked --workspace` 使用真实 HTTP/mTLS 和临时数据库，验证鉴权、原请求去重、工件边界、迁移、进程归属及旧 Daemon 保留，也覆盖缺少工件声明时不提交、不批准和只读模式的服务器写拦截。没有真实模型调用。

```sh
cargo +stable build --locked -p hmesh-cli -p hmesh-fixture
npm ci --ignore-scripts
npx playwright install chromium
npm run test:panel
npm run test:project-work
```

Playwright 版本由 package-lock 固定，仅为开发回归依赖。可用 HMESH_PLAYWRIGHT_MODULE 指定已安装模块，用 HMESH_CHROME 指定本机 Chromium。两个独立临时 Node 与明确标识的 fixture 验证新建、审批、丢失确认、恢复不重复 attempt、核验通过/失败、Agent 生命周期、XSS、手机布局和关闭操作；这不代替新的真实跨机模型验收。CI 在 Linux 自动执行浏览器回归。

原生 Mac/Windows release 运行包及实际解压回归见 [打包与启动](runtime-packages.md)。运行包无需 Rust/npm，不带项目、模型凭据、Harness 或 Tailscale。初版面板的历史基线见 [原验收记录](evidence/latest-local-panel.json)。

2026-11-01 开发回归：79 项 Rust、14 项 Node 协议检查、20 项浏览器流程、9 项 Mac 实际运行包检查通过，fmt/Clippy 通过。三项既有本机 mTLS/修复替身/防重放流程复测通过。见 [本地脱敏记录](evidence/latest-panel-workflow.json)，跨平台 CI 与运行包结果以对应 PR/workflow 为准。

0.0.1 的快照、独立工作目录 diff、队列等待原因与项目/Agent 接入向导见 [本机可靠性与接入](local-reliability.md)。

2026-11-23 Mac 本机回归：本轮预检、结果更新、审批待办与旧 Daemon 兼容完成；Rust 工作区、fmt、Clippy 通过，三套浏览器回归共 50 项、持久工作流 11 项通过。均使用临时 loopback 节点和明确的 fixture，真实模型调用为 0；Windows 操作确认按本轮范围暂不进行。见[脱敏验收记录](evidence/latest-delegation-ux.json)。
