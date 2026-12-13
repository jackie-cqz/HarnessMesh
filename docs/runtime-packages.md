# 原生运行包

`Native runtime` GitHub Actions 为 Mac arm64 与 Windows x64 生成原生 release 运行包；以实际 runner 平台/CPU 和包内 manifest 为准。运行 CLI/面板无需 Rust、npm 或前端构建工具，MCP 也已包含。

从检查通过的 workflow 下载对应 artifact，再解压其中的 `.tar.gz`（Mac）或 `.zip`（Windows）。这是版本化的未签名开发包，提供显式登录自启管理，没有系统安装器或自动更新；SHA-256 用于检测文件变化，不是发行者签名。

Mac 双击 `start-mac.command`，或在终端执行：

```sh
./start-mac.command /absolute/existing/node
```

Windows 在包目录使用系统 Windows PowerShell：

```powershell
powershell -NoProfile -File .\start-windows.ps1 -DataDir 'C:\absolute\existing\node'
```

默认数据目录是包内 `data`。启动器先执行 `daemon ensure --init`，然后打开只读监控。空目录初始化为仅供本机使用的节点，已有目录沿用身份、项目、策略和凭据。默认监控端口为 38900。Windows 可传 `-Port 38901`，其他平台可指定第二个参数，或在 Daemon 已启动时执行 `./hmesh --data-dir PATH panel --port 38901`。

完整访问链接仅在本机终端显示，请勿转发。Ctrl+C 只关闭监控。确认任务结束后，使用同一运行包和数据目录单独执行 `hmesh --data-dir PATH daemon stop`。旧 Daemon 需要在本机显式升级并重启。升级已有实例前请先[备份节点](local-reliability.md#离线备份与恢复)。当前版本使用 schema 35，迁移后请勿用旧版程序写入该数据库。

包不含 Harness、其 Node.js 运行时、模型密钥或 Tailscale。真实任务需要执行端 owner 独立配置这些依赖、Agent 与项目授权。不会复制个人配置、扩大策略或自动调用模型。

## 本地打包与回归

在源仓库根目录执行：

```sh
cargo +stable build --release --locked -p hmesh-cli -p hmesh-mcp
node scripts/package-runtime.mjs --out target/my-new-bundle
node scripts/package-smoke.mjs --archive-dir target/my-new-bundle
```

只复制固定 CLI/MCP 二进制，生成启动器、说明、NOTICE、manifest 和校验清单。输出目录必须新建，避免旧文件混入。Windows 使用系统 Compress-Archive；Mac 使用 tar。manifest 包含 OS/CPU、源 commit、dirty 标记和文件 hash；未提交源码构建会标 dirty，CI 包绑定 PR commit。

回归解压运行包、核对清单与哈希，分别用独立 CLI 和平台启动器启动临时节点，鉴权读取监控数据，确认关闭监控后 Daemon 仍在运行，再显式停止 Daemon。启动失败保留有界错误摘要并隐藏面板访问令牌。测试子进程 PATH 不含 Rust 或 Node，无模型调用、无个人 Harness 配置，不等于新的真实跨机验收。

升级预检、离线备份恢复与登录自启命令见 [本机可靠性与接入](local-reliability.md)。自启安装必须由 owner 显式执行，不会在解压或打开面板时启用。
