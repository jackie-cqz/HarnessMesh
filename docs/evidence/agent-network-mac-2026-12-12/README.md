# Mac 三节点验收 · 2026-12-12

[架构设计](../../proposals/agent-networking-infrastructure-spec.html) · [验收手册](../../agent-network-acceptance.md) · [HTML 报告](acceptance.html) · [完整结果](report.json) · [独立复核](audit.json)

同一台 Mac 上的三个独立 Daemon 使用回环 mTLS，各有自己的身份、数据目录与测试仓库。A 分别与 B、C 配对。B 和 C 之间没有直接配对。要查看可展开的证据，请在本地打开本目录的 `acceptance.html`，保留同目录下的 JSON 和补丁文件。

## 真实模型联调

A 运行 Pi 1.4.0，B、C 运行 DeepSeek Harness 0.2.2-rc.5。三端使用 `deepseek-v4-flash`。Pi 通过 MCP 查找候选、派发请求并读取回复。DSH 通过 ACP 回答会话。验收脚本按固定条件审阅输入并批准指定请求，通过 MCP 重现故障和撤权。固定测试由 Node.js 运行。

| 用例 | 结果 | 证据 |
| --- | --- | --- |
| M1 新节点与版本筛选 | C 获授权后 877 ms 内出现在本轮查询里。C 缺少指定提交，Pi 选中 B。 | [候选与工具调用](report.json) |
| M2 能力约束与会话 | 无匹配项目、配方或 SDK 时不能选用对应目标。B 建议将向下取整改为四舍五入。 | [会话复核](audit.json) |
| M3 未提交改动交付 | 脚本应用 DSH 建议，只冻结一个文件。Pi 预检、提交，B 从 1 项失败变为 3 项通过。 | [代码修改](invoice.patch) · [工件](90f13a6f-c348-4b50-98f6-53d081f30764.json) |
| M4 运行中断线 | 仅隔离 A 与 B。B 在断线期间封存结果，重连后按原请求取回同一次执行。 | [工件](97c0e2a0-7d2d-4393-8f7f-66c91a4656cc.json) |
| M5 预检后撤权 | 旧选择无法提交。执行端没有对应任务或输入。 | [拒绝记录](report.json) |
| M6 受理响应丢失 | 恢复原待批请求，重复提交只返回 B 的第一次执行。 | [工件](6228c7e2-5e05-4752-b85c-8d0c28db8590.json) |
| M7 新请求切换执行端 | C 补齐 Git 提交，B 停机。Pi 重新选择 C，固定测试通过，DSH 复算得到 11 分。 | [工件](2cf2e232-20ac-4075-a4b3-fc0b62612ab7.json) |

两端记录共对应 4 个固定测试和 2 个会话。4 份工件均与执行端封存内容逐字节一致。每份工件的原始文件名为 `out/hmesh-test-evidence.json`，这里用请求 ID 命名。可将各文件的 SHA-256 与 `audit.json` 中的 `artifacts` 核对。用量仅含最终一轮的客户端实际记录，未估算费用。

## 单机替身回归与待验证范围

[独立的 T01–T09 替身报告](three-daemon-fixture-report.json)使用三个本机 Daemon 和替身 ACP，模型调用数为零。跨机路由、物理断网、Windows SDK 正向匹配和独立 Windows 节点上的验收仍待完成。两轮单机结果均不计入三台独立主机的验收。
