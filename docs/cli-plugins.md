# CLI 插件管理与调度

构建：`cargo build -p v9-core --bin v9-cli`。
入口：`target/debug/v9-cli help`。支持 macOS/Linux/Windows 的可执行程序；程序需自行安装且位于 PATH，或注册其绝对路径。

## 钉钉 dws

根据 https://github.com/DingTalk-Real-AI/dingtalk-workspace-cli 安装并完成企业授权及登录，然后执行：

```sh
v9-cli register dingtalk dws
v9-cli run dingtalk --help
v9-cli disable dingtalk
v9-cli enable dingtalk
```

登录需要交互时直接在终端运行平台 CLI；管理器的执行 stdin 关闭。管理器不会安装第三方软件，也不管理平台凭证。

## 定时任务

```sh
v9-cli schedule dws-help dingtalk 3600 --help
v9-cli list
v9-cli tick
v9-cli pause dws-help
v9-cli resume dws-help
v9-cli unschedule dws-help
v9-cli remove dingtalk
```

schedule 参数依次为任务 ID、插件 ID、间隔秒数及原始参数。首次执行在一个间隔后；恢复从当前时间重新计算。使用操作系统定时器周期调用 `v9-cli tick`（建议每分钟），程序本身不驻留后台。错过的周期不补跑；任务串行执行，记录最近退出码，失败后等待下个周期。禁用插件时跳过其任务。

配置默认 `~/.v9/cli.json`，可通过 `V9_CLI_CONFIG` 修改。配置包含插件启用状态、任务参数、下次执行时间及最近退出码。不要将密码或令牌写入参数。stdout/stderr 继承调用终端，不存入配置。

执行不经过 shell，参数中的 shell 字符按字面传递。单次执行超时为 300 秒，只终止直接子进程；不提供进程树终止、运行中取消或并发执行。注册任意程序代表允许执行该程序，不构成沙箱。

命令持有注册表独占锁，运行任务期间管理命令会返回 busy，稍后重试。异常崩溃后需确认无运行进程再删除配置旁的 `.lock` 文件。保存使用同目录临时文件加 rename。桌面左侧 CLI 入口提供插件与任务管理；桌面后台每秒检查到期任务，关闭软件后停止。Agent 的 cli 工具通过 v9/cli 回到客户端执行，与独立命令共享同一配置。没有常驻系统服务。

## 桌面及 Agent

点击左侧 CLI 字样图标打开管理页。填写插件 ID 和可执行程序，或点击“钉钉 dws”填充示例后注册。参数使用 JSON 字符串数组，例如 `["--help"]`，避免命令行分词歧义。选择插件后可立即执行，或指定任务 ID 与间隔创建任务。输出上限为 stdout/stderr 各 64 KiB。界面显示最近输出、任务下次时间及退出码。执行期间注册表忙时会返回 busy，可待任务结束后重试。

Agent 工作区工具 `cli` 接受 `{ "args": ["list"] }`，其他操作沿用独立命令参数，例如 `{ "args": ["run", "dingtalk", "--help"] }`。工具在用户电脑执行，代理不会运行本机 CLI。更新后需重启桌面及代理并新建 Agent 会话以发现新工具。

## 权限安全围栏

规则在 `crates/v9-core/src/cli_policy.rs`。命令分三级：只读（直接执行）、会修改（需授权）、高风险（需授权，授权 2 分钟内有效，如 `v8ctl exec/rm/service`、Telegram 删除/踢人）。不认识的程序一律按“会修改”处理。

- 用户自己在界面或 `v9-cli` 里执行的命令不受限制；围栏针对 Agent（`cli` 工具）和无人值守的计划任务。
- Agent 执行会修改的命令时不会真正运行，而是生成授权请求（`approvals`），界面通知用户；用户“允许一次”后，Agent 再执行完全相同的命令才会运行，且只能用一次（10 分钟内，高风险 2 分钟）。拒绝后该命令不能重试。例外：用户已放行钉钉里的单发消息（`chat +send-to-group`、`+messages-send`、`+messages-reply`、`+dm`、`+messages-send-card`），这些按读操作处理、不需审批；群发（`+broadcast`）和其他修改仍需审批。放行只看命令本身，不看消息内容。
- Agent 不能执行 `register`、`enable`、`disable`、`remove`、`approve`、`deny`、`authorize`。
- 计划任务如果会修改，创建时必须由用户勾选授权（`v9-cli authorize <task>`），否则执行时被拦下，`last_exit` 为 -2。
- 围栏只管 `cli` 工具；Agent 用自己的终端绕过它，由用户的权限模式管。

## 已接入的 CLI

| 插件 | 程序 | 说明 |
|---|---|---|
| `dingtalk` | `dws` | 消息监控、人员职责、已分派事项，见下 |
| `v8` | `v8ctl` | 服务器运维；需在 V8 桌面端批准授权 |
| `telegram` | `tg`（tgctl） | 个人账号；需要 `~/.v9/telegram/.env` 里的 `TG_API_ID`/`TG_API_HASH`，并运行一次 `tg login` |

程序通常不在 PATH 中：Agent 的 `dws chat ...` 要写成 `cli` 工具的 `["run","dingtalk","chat",...]`。

## 计划任务页与钉钉消息监控

左侧时钟图标打开计划任务页：间隔任务（固定间隔）和常驻的钉钉消息监控。数据存在 `~/.v9/client.db`（SQLite）。

- 监听范围可多选：单聊、群聊 @我、全部群聊；每路是一个 `dws event +listen-im` 进程，断线自动重连。
- 群里 @我 后持续订阅该群，消息只存库；会话安静一段时间（群聊默认 60 秒，单聊默认 8 秒）后，把这批消息连同人员表一起交给所选机器人。
- 人员与职责表（姓名、角色、是否领导、负责/可聊的范围）决定单聊能聊什么、群里的事交给谁（不交给领导）。
- 机器人通过 app 工具的 `assign`、`assignment_update`、`assignments` 记录“已分派事项”；有未关闭事项的群一直保持订阅，处理人发言会触发下一批通知，事项超过设定小时数没有进展会提醒机器人。
