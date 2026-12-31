# WebSocket 协议接入指南


## 1. 总览

```

- 传输层是 **WebSocket 文本帧**,一帧一条 **JSON-RPC 2.0** 消息。
- 消息内容是 **ACP(Agent Client Protocol)**,`protocolVersion` 为 `1`。代理基本是透明转发,只改写少数字段(见第 7 节)。
- 在 ACP 之上,V9 增加了一组 `v9/*` 扩展方法(见第 8、9 节)。
- 一个 WebSocket 连接对应一个 agent 进程。连接断开,agent 进程随之结束(可恢复连接除外,见第 4 节)。

## 2. 建立连接

### 2.1 URL

```
ws://154.217.255.196:33500/?token=ehfQh7zHkkpuu5iDLzU5qwsDKBYG2LDnEAaXC3jt&agent=Claude[&depth=N]
```

| 参数 | 必填 | 说明 |
|---|---|---|
| `token` | 是 | 共享密钥(服务端至少 16 字符)。也可以用请求头 `Authorization: Bearer TOKEN`。参数值要做 percent-encoding。 |
| `agent` | 否 | agent 名称,不区分大小写。缺省用服务端的默认 agent,没有默认就用配置里的第一个。 |
| `depth` | 否 | 级联深度,仅代理之间使用。普通客户端不要传。超过 4 会被拒绝。 |
| `stats` | 否 | `stats=1` 时只返回内存历史,见第 10 节。 |


### 2.2 握手失败时的 HTTP 状态码

握手阶段限时 15 秒。失败时代理直接返回 HTTP 状态码,不会升级为 WebSocket:

| 状态码 | 含义 |
|---|---|
| 400 | `x-v9-stream` 头无效 |
| 401 | token 错误 |
| 403 | 来源 IP 不在 `--allow` 白名单(回环地址永远放行) |
| 404 | agent 名称不存在 |
| 410 | 可恢复连接的 stream key 已过期(见第 4 节) |
| 500 | 代理无法生成 stream key |
| 503 | 会话数已达 `--max-conn`(默认 16) |
| 508 | 级联过深 |

响应体是一行简短文字原因。

## 3. 消息格式

- 只使用**文本帧**。二进制帧会被忽略。
- 每帧一条完整 JSON 对象,没有分隔符和长度前缀。
- 格式是 JSON-RPC 2.0:
  - 请求:`{"jsonrpc":"2.0","id":1,"method":"…","params":{…}}`
  - 通知:没有 `id`
  - 响应:`{"jsonrpc":"2.0","id":1,"result":{…}}` 或 `"error":{"code":…,"message":"…"}`
- 双向都会发起请求。代理/agent 也会向客户端发请求(权限确认、读写文件、执行命令等),客户端必须回复,否则 agent 会卡住。
- 单帧最大约 16 MiB(带图片的 `session/prompt` 注意控制大小)。

### 3.1 保活

- 代理每 15 秒发一次 WebSocket Ping,客户端要回 Pong(标准库一般自动回复)。
- 代理 45 秒没收到客户端任何数据,就判定连接已死。
- 客户端也建议每 20 秒左右发一次 Ping,防止 NAT 或负载均衡器掐断空闲连接。
- 发送一帧的限时为 12 秒加上按 64 KB/s 折算的传输时间,超时视为断线。

## 4. 两种连接模式

### 4.1 普通模式(默认,最简单)

握手时不带 `x-v9-stream` 头。之后每个文本帧就是一条 JSON-RPC 消息,没有任何包装。连接一断,会话就结束。适合脚本和短连接。

### 4.2 可恢复模式(推荐给桌面/移动客户端)

电脑休眠、切换网络都会让 socket 断开。可恢复模式让**同一个逻辑会话跨越多个 WebSocket**,断线后 agent 进程和会话继续保留,最长 30 分钟。

**第一步:新建会话。** 握手请求带头 `x-v9-stream: new`。握手响应里会有同名头,值是 64 位十六进制的 **stream key**。如果响应没有这个头,说明对端是旧版代理,只能按普通模式使用。

**第二步:带序号的帧。** 开启后,两个方向的每个文本帧都变成:

```
<序号>\n<JSON-RPC 消息>
```

- 序号是十进制整数,每个方向各自从 1 开始递增。
- 确认帧(ack)格式是 `0\n<N>`,表示"我已按顺序收到对方发来的、序号不超过 N 的所有帧"。收到数据帧后要回 ack。
- 收到 ack 后,发送方可以丢弃序号 ≤ N 的缓存。
- 收到重复帧(序号 ≤ 已收到的最大值)时,只重新回 ack,**不要**再次转交给上层(否则同一个 prompt 会执行两次)。
- 序号出现空洞(大于已收到最大值 + 1),或 ack 里的 N 超过自己已发送的最大序号,都属于协议错误,应关闭连接。
- 发送缓存上限:64 MiB 或 65536 帧。超过后代理会结束会话。

**第三步:断线重连。** 重新发起 WebSocket 握手,带上头 `x-v9-stream: <key>`,并使用**相同的 token、agent、depth**。

- 成功时,响应头回显同一个 key。双方各自从第一条未确认的帧开始重放。
- key 不存在或已过期返回 `410`,此时应放弃该会话,重新新建。
- 宽限期为 **30 分钟**(代理端 `GRACE`)。期间代理继续缓存 agent 的输出。
- 建议退避重试:起始 250 ms,每次翻倍,上限 5 秒,整体不超过 30 分钟。
- 新 socket 连上时,旧 socket 即使还没超时也会被替换。

**重放示例**(`>` 客户端发,`<` 代理发):

```
> GET /?token=…&agent=Claude   x-v9-stream: new
< 101 Switching Protocols       x-v9-stream: 9f2c…(key)
> 1\n{"jsonrpc":"2.0","id":1,"method":"initialize",…}
< 0\n1
< 1\n{"jsonrpc":"2.0","id":1,"result":{…}}
> 0\n1
        …(断线)…
> GET /?token=…&agent=Claude   x-v9-stream: 9f2c…
< 101                           x-v9-stream: 9f2c…
< (重放代理尚未被确认的帧)
```

## 5. ACP 会话流程

下面是一次典型对话。字段细节以 ACP 规范(agentclientprotocol.com)为准,这里只列 V9 相关的部分。

### 5.1 initialize

```json
{"jsonrpc":"2.0","id":1,"method":"initialize","params":{
  "protocolVersion":1,
  "clientCapabilities":{"fs":{"readTextFile":true,"writeTextFile":true},"terminal":true},
  "clientInfo":{"name":"my-client","title":"my-client","version":"0.1.0"},
  "_meta":{"v9":{"computer":{"os":"macOS","arch":"aarch64","shell":"/bin/zsh","home":"/Users/a","folder":"/Users/a/proj","terminal":true}}}
}}
```

- `clientCapabilities`:只有客户端**真的持有项目目录**并愿意让 agent 读写文件、执行命令时,才把 `fs.readTextFile`、`fs.writeTextFile`、`terminal` 全部设为 `true`。没有项目目录的客户端(纯聊天)全部填 `false`,代理就不会启用工作区桥接。
- `_meta.v9.computer`:可选,描述客户端所在电脑(`os`、`arch`、`shell`、`home`、`folder`、`terminal`、`app`、`skills`、`cli` 等)。代理会把它清洗后写进 agent 的系统提示。

响应里 V9 加的字段在 `result._meta.v9`:

| 字段 | 含义 |
|---|---|
| `agents` | 该代理提供的所有 agent 名称,可用来做下拉选择 |
| `defaultAgent` | 不指定 `agent` 时使用的 agent |
| `claudeUsage` / `codexUsage` | 为 `true` 表示代理能响应对应的用量扩展方法(见第 9.5 节) |

### 5.2 新建或恢复会话

```json
{"jsonrpc":"2.0","id":2,"method":"session/new","params":{"cwd":"/Users/a/proj","mcpServers":[]}}
```

- 可用方法:`session/new`、`session/load`、`session/resume`、`session/fork`。恢复时优先用 `session/resume`,agent 不支持再退回 `session/load`(它回放的历史应由客户端丢弃,因为界面上已经有了)。
- `cwd` 是**客户端电脑上的路径**。代理不会信任它(见第 7 节)。
- 客户端应自己保存 ACP `sessionId`,重启后用它恢复。
- 响应的 `result._meta.v9.plugins` 列出代理给这个会话挂上的工具服务(例如 `v9-workspace`、`v9-collab`)。

### 5.3 对话

- `session/prompt`:发送用户消息。`prompt` 是内容块数组(`text`、`image` 等)。agent 完成后以 `result.stopReason` 回复。
- `session/update`(通知,agent→客户端):流式输出、工具调用、计划等。
- `session/request_permission`(请求,agent→客户端):工具需要用户批准,客户端必须回复选择结果。
- `session/cancel`(通知,客户端→agent):取消当前一轮。
- `session/set_mode`、`session/set_config_option` 等按 ACP 规范使用。
- 斜杠命令受代理限制,见第 7.3 节。

### 5.4 空闲回收(对客户端透明)

代理默认在 agent 空闲 30 分钟后结束其进程(`--idle-timeout`,0 表示关闭)。客户端连接保持不断。下一个请求到来时,代理重启 agent 并恢复原 sessionId 以及已确认的模型/模式选择。恢复失败或超过 30 秒,该请求会收到:

```
error -32000: Could not restore the original session (…). Request not sent. Retry to restore.
```

客户端重试即可,请求并未发给 agent。

## 6. 代理反向调用客户端的方法

当客户端在 `initialize` 声明了工作区能力,代理会给 agent 挂一个只在本连接内可用的 `v9-workspace` MCP 服务。agent 调用它的工具时,代理转成**对客户端的 JSON-RPC 请求**,走同一个 WebSocket。客户端必须实现这些方法并**回复**。

请求 id 是字符串,形如 `"v9w-12"`。回复时原样带回同一个 id。

### 6.1 标准 ACP 方法

| 方法 | 说明 |
|---|---|
| `fs/read_text_file` | `{sessionId,path,line?,limit?}` → `{content}` |
| `fs/write_text_file` | `{sessionId,path,content}` → `{}` |
| `terminal/create` | `{sessionId,command,args,cwd?}` → `{terminalId}`。代理用它执行 `sh -c <command>` |
| `terminal/wait_for_exit` | `{sessionId,terminalId}` → `{exitCode?,signal?}` |
| `terminal/output` | → `{output,…}` |
| `terminal/kill`、`terminal/release` | 终止、释放 |

**安全要求(客户端必须自己做)**:代理不信任 agent,客户端也不应信任代理。客户端应把 `fs/*` 和 `terminal/*` 限制在项目目录内。路径要先规范化(解析 `..` 和符号链接)再检查,命令的 `cwd` 同理。命令超时由代理控制(默认 120 秒,最长 1800 秒)。

### 6.2 V9 扩展方法(设备工具)

这些方法对应 agent 可用的"电脑工具",只有客户端自己声明并实现的才会被用到:

`v9/cli`、`v9/documents`、`v9/pdf`、`v9/spreadsheets`、`v9/computer`、`v9/ask_user`、`v9/browser`、`v9/simulator`、`v9/terminal`、`v9/app`、`v9/http`、`v9/skill`

- `params` 就是 agent 传的工具参数(代理已去掉 `purpose` 字段)。
- 成功返回:`{"text":"…","image":{"data":"<base64>","mimeType":"image/png"}}`,`image` 可省略。
- 失败返回标准 JSON-RPC `error`,`message` 会原样展示给 agent。
- 不支持的工具直接返回 `error`(例如 `-32601`),agent 会收到错误文字。
- `v9/ask_user` 应弹出单选对话框并返回所选文本;`v9/terminal`、`v9/computer`、`v9/http` 等有副作用的工具,客户端应按自己的安全策略征得用户同意。
- 可用的 `skill` 列表通过 `initialize` 的 `_meta.v9.computer.skills` 声明(最多 60 个,含 name 和 description)。

## 7. 代理对客户端消息的改写与限制

默认(未加 `--host-tools`)情况下,代理对运行在**自己机器上**的 agent 做"封闭"处理,因为客户端不应该能碰到代理所在的机器:

1. **`cwd`**:`session/new|load|resume|fork` 的 `cwd` 被替换成代理的 `--cwd`,客户端指定的路径无效。agent 通过 `v9-workspace` 工具读写客户端的文件。
2. **`mcpServers`**:客户端提供的 stdio 类型服务(本质是命令行)被丢弃,HTTP/SSE 类型保留。代理会追加 `v9-workspace`(有项目目录时)和 `v9-collab`(多 agent 协作,可用 `--no-collab` 关闭)。
3. **`_meta`**:客户端带的 `_meta`(含 agent 选项、权限模式、hooks、环境变量)被丢弃。agent 自带的文件/shell 工具(Claude Code 的 `Bash`、`Read`、`Write`、`Edit` 等)被关闭,只保留 `Task`、`TodoWrite`、`WebFetch`、`WebSearch`、`ExitPlanMode`。
4. 代理自己的 `V9_TOKEN`、`V9_AGENT`、`V9_AGENTS_FILE` 不会传给 agent 进程。
5. 级联到另一个代理时(`Kind::Upstream`)不做以上改写,由下游代理自己处理。

### 7.3 斜杠命令围栏

以 `/名称` 开头的 `session/prompt` 文本会被 agent 当作命令执行,其中 `/login`、`/add-dir`、`/mcp`、`/permissions` 会影响代理所在机器。因此默认只放行:

```
compact, context, cost, usage, status, help
```

- 被拒绝的消息不会到达 agent(也不会唤醒空闲的 agent),客户端收到:`error -32000: The slash command /xxx is not allowed on this proxy …`。
- 以 `!` 开头的消息(Claude Code 的 shell 模式)同样被拒绝,错误信息是 `Shell mode … is not allowed …`。
- 路径形式如 `/etc/hosts` 不是命令,不受影响。
- agent 通过 `available_commands_update` 通知公布的命令列表,也已被裁剪到白名单,客户端可以直接用来做补全。
- 运维可用 `--slash-allow` / `V9_SLASH_ALLOW` 调整。

## 8. 代理自己处理的 V9 扩展方法(客户端→代理)

这些请求不会转给 agent,由代理直接回复。只对运行在代理本机的 agent 有效。

### 8.1 `v9/fetch_file` 取回 agent 生成的文件

agent 运行在代理机器上,它在回复里提到的图片、报告等文件在代理的磁盘上,客户端用这个方法取回。

```json
{"jsonrpc":"2.0","id":9,"method":"v9/fetch_file","params":{"path":"/home/v9/work/report.pdf"}}
```

成功:`{"name":"report.pdf","size":12345,"data":"<base64>"}`

限制:

- 路径必须是 agent **在本连接里自己写出过的绝对路径**(出现在它发来的消息文本中),否则被拒绝。
- 扩展名白名单:`png jpg jpeg gif webp bmp svg pdf doc docx xls xlsx ppt pptx csv tsv txt md json html zip mp3 wav mp4 mov`。
- 文件不超过 10 MiB。同时最多 32 个待处理下载,超出返回 `too many pending downloads`。
- 文件被取走后,默认 24 小时被代理删除(`--artifact-ttl`,0 表示保留)。
- 错误一律返回 `error -32000`,`message` 为原因。

### 8.2 `v9/upload_file` 上传小文件

```json
{"jsonrpc":"2.0","id":10,"method":"v9/upload_file","params":{"name":"notes.docx","data":"<base64>"}}
```

返回 `{"path":"/home/v9/.v9/uploads/<随机>/notes.docx"}`。对 Word、Excel 文件还会生成一份文本副本,并返回 `text_path`。把 `path` 放进 prompt 里,agent 就能读到文件。

限制:单文件不超过 10 MiB;文件名不能为空、不能以 `.` 开头,会去掉路径部分。

### 8.3 `v9/upload_file_chunk` 分块上传大文件

用于超过 10 MiB 的文件,最大 1 GiB。每块 **512 KiB**(最后一块可以更短),按顺序发送:

```json
{"jsonrpc":"2.0","id":11,"method":"v9/upload_file_chunk","params":{
  "name":"big.bin","token":"任意≤64字符的上传标识","size":734003200,"offset":0,"data":"<base64,512KiB原始数据>"}}
```

- 响应 `{"offset":524288}` 表示已写入的位置。最后一块的响应额外带 `"path"`。
- 校验规则:`name`、`token`、`size` 在整个上传中保持不变;`offset` 必须等于已写入的位置;非末块的解码后长度必须正好是 512 KiB。
- 一个连接同时只有一个未完成的上传,两块之间的间隔超过 120 秒视为过期。出错后部分文件会被删除,需要从 `offset=0` 重来。
- 完成后的文件与 `v9/upload_file` 一样,走 24 小时清理。

### 8.4 `v9/forget_session` 删除会话记录

用户在客户端删除一个对话时调用,清理 agent 在代理机器上保存的会话数据。

```json
{"jsonrpc":"2.0","id":12,"method":"v9/forget_session","params":{"sessionId":"6d4295fe-194e-4093-aae3-8cf6ec0f7021"}}
```

返回 `{"removed":5}`(删除的文件和目录数)。代理会先停掉 agent 进程,再清理 Claude(`~/.claude/projects/…`)和 Codex(`~/.codex/sessions/…`)保存的记录。`sessionId` 只能是 8–64 位字母数字和 `-`,否则返回错误。调用之后,同一连接上的 agent 进程已被停止。

## 9. 用量与额度查询

### 9.1 标准方法

如果 agent 的 `agentCapabilities.quota` 是对象,可以直接用 ACP 的 `quota/status`。

### 9.2 V9 扩展:`v9/claude_usage` 与 `v9/codex_usage`

这两个方法由代理直接回答,读取的是**代理所在机器**上 agent 的登录账号,token 不会发给客户端。只有 `initialize` 响应里 `_meta.v9.claudeUsage` 或 `codexUsage` 为 `true` 时才可用,且要用与 agent 匹配的那一个。

查询:`params` 为 `{}`。

```json
{"snapshot":{"windows":[…],"resets":2,"offer":{"account":"<不透明id>","credit":{"id":"…","title":"…","expires_at":1767225600}},"grants":[{"title":"…","left":1,"expires_at":1767225600,"covers":["five_hour"],"usable":true,"needs_limit":false}]},"outcome":null}
```

兑换免费重置:`params` 为 `{"claim":{"account":"<offer.account>","credit_id":"<credit.id>","key":"<幂等键,≤64字符>"}}`。`outcome` 取值:`reset`、`alreadyRedeemed`、`nothingToReset`、`noCredit`、`cooldown`。

错误码:

| 码 | 含义 |
|---|---|
| -32120 | 账号已变化,需要重新查询 |
| -32121 | 结果未确认 |
| -32122 | 缺少所需的命令行工具 |
| -32123 | 需要重新登录 |

代理端对服务有 60 秒缓存,客户端每 10 秒轮询是可以的。

## 10. 内存历史:`?stats=1`

不需要启动 agent。用相同的 token 连接 `ws://HOST:PORT/?token=…&stats=1`,代理会发一条文本消息后关闭:

```json
{"intervalSecs":300,"samples":[[1767225600,102400,512,2,1],…]}
```

每个采样是 `[Unix 秒, 主进程常驻内存 KiB, 整个服务内存 MiB, 当前客户端连接数, agent 子进程数]`,采样间隔 300 秒,保留约一周。仅 Linux 有数据。旧版代理会忽略这个参数,所以客户端应设置 10 秒超时,并检查结果里是否有 `samples` 字段。

## 11. 多 agent 协作与级联

- 代理会给每个 agent 挂一个 `v9-collab` MCP 服务(仅回环地址、每个进程独立密钥),提供 `v9_list_agents`、`v9_ask_agent`。客户端不需要实现任何东西。被委托的 agent 请求权限时默认被拒绝(`--collab-approve` 可改)。
- 级联:在代理配置里写 `--agent 'Far=ws://10.0.0.3:8765/?token=<对方token>&agent=Codex'`,对客户端来说它就是一个普通 agent。工作区请求会沿链路回到最初的客户端。

## 12. 错误处理要点

| 现象 | 处理 |
|---|---|
| 握手 401/404/503 等 | 提示用户检查 token、agent 名、服务端容量,不要自动重试 |
| 握手 410(可恢复模式) | 会话已丢失,新建会话并用 `session/resume` 或 `session/load` 恢复 |
| 连接断开(普通模式) | 重新连接后,用保存的 sessionId 调 `session/resume` / `session/load` |
| 请求返回 `-32000` + 斜杠命令/shell 模式提示 | 向用户展示原因,不要重试 |
| 请求返回 `Could not restore the original session` | 稍后重试同一请求 |
| 收到代理发来的请求而无法处理 | 必须回复一个 error,否则 agent 会一直等待 |

## 13. 最小示例

### 13.1 Python(普通模式,单次对话)

```python
import asyncio, json, itertools
import websockets  # pip install websockets

URL = "ws://HOST:PORT/?token=YOUR_TOKEN&agent=Claude"
ids = itertools.count(1)

async def main():
    async with websockets.connect(URL, max_size=32 * 1024 * 1024, ping_interval=20) as ws:
        pending = {}

        async def call(method, params):
            i = next(ids)
            fut = asyncio.get_running_loop().create_future()
            pending[i] = fut
            await ws.send(json.dumps({"jsonrpc": "2.0", "id": i, "method": method, "params": params}))
            return await fut

        async def reader():
            async for raw in ws:
                m = json.loads(raw)
                if "method" in m and "id" in m:           # 代理/agent 发来的请求,必须回复
                    if m["method"] == "session/request_permission":
                        opt = m["params"]["options"][0]["optionId"]   # 示例:直接选第一项,真实客户端应询问用户
                        res = {"outcome": {"outcome": "selected", "optionId": opt}}
                        await ws.send(json.dumps({"jsonrpc": "2.0", "id": m["id"], "result": res}))
                    else:
                        err = {"code": -32601, "message": "method not found"}
                        await ws.send(json.dumps({"jsonrpc": "2.0", "id": m["id"], "error": err}))
                elif "method" in m:                          # 通知
                    u = m["params"].get("update", {})
                    if u.get("sessionUpdate") == "agent_message_chunk":
                        print(u["content"].get("text", ""), end="", flush=True)
                elif m.get("id") in pending:                 # 响应
                    pending.pop(m["id"]).set_result(m)

        task = asyncio.create_task(reader())
        init = await call("initialize", {
            "protocolVersion": 1,
            "clientCapabilities": {"fs": {"readTextFile": False, "writeTextFile": False}, "terminal": False},
            "clientInfo": {"name": "demo", "title": "demo", "version": "0.1"},
        })
        print("agents:", init["result"].get("_meta", {}).get("v9", {}).get("agents"))
        sess = await call("session/new", {"cwd": "/", "mcpServers": []})
        sid = sess["result"]["sessionId"]
        done = await call("session/prompt", {"sessionId": sid, "prompt": [{"type": "text", "text": "Say hello in one sentence."}]})
        print("\nstop:", done["result"]["stopReason"])
        task.cancel()

asyncio.run(main())
```

这个示例把工作区能力全部设为 `false`,所以 agent 无法访问任何文件,但可以对话。示例里自动批准权限只是为了简短,真实客户端必须由用户决定。

### 13.2 用 `websocat` 做连通性检查

```sh
websocat "ws://HOST:PORT/?token=YOUR_TOKEN&agent=Claude"
# 然后粘贴一行:
# {"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":1,"clientCapabilities":{"fs":{"readTextFile":false,"writeTextFile":false},"terminal":false}}}
```

能收到包含 `agentCapabilities` 的响应,就说明 token、agent 和网络都通了。

## 14. 客户端实现检查清单

- [ ] 握手使用 `token`,可选 `agent`;处理第 2.2 节的状态码。
- [ ] 回复 WebSocket Ping,并每 20 秒左右发送 Ping;45 秒没有收到任何数据时主动重连。
- [ ] 需要在休眠、网络切换后保留会话时,实现第 4.2 节的可恢复模式(序号、ack、重放、410 处理)。
- [ ] `initialize` 中如实声明 `clientCapabilities`;只有真的持有项目目录时才声明 `fs` 和 `terminal`。
- [ ] 实现 `session/request_permission` 并让用户决定。
- [ ] 如果声明了工作区能力:实现 `fs/*`、`terminal/*`,并把它们限制在项目目录内。
- [ ] 对任何不认识的请求都回复 error,不要沉默。
- [ ] 保存 ACP `sessionId`,重连后用 `session/resume`(其次 `session/load`)恢复,并丢弃 `session/load` 回放的历史。
- [ ] 需要取回 agent 文件或上传附件时,使用 `v9/fetch_file`、`v9/upload_file`(`_chunk`)。
- [ ] 删除对话时调用 `v9/forget_session`。
- [ ] 读取 `initialize` 响应里的 `_meta.v9.agents`,让用户选择 agent。

## 15. 服务端参数速查

| 参数 | 环境变量 | 说明 |
|---|---|---|
| `--token` | `V9_TOKEN` | 必填,至少 16 字符 |
| `--listen` | `V9_LISTEN` | 默认 `0.0.0.0:8765` |
| `--agent NAME=CMD` | `V9_AGENT` | 可重复。CMD 是本地命令或另一个代理的 `ws://` 地址 |
| `--agents-file` | `V9_AGENTS_FILE` | 每行一个 `NAME=CMD`,`#` 为注释 |
| `--default-agent` | `V9_DEFAULT_AGENT` | 客户端没指定 agent 时使用 |
| `--cwd` | `V9_CWD` | agent 的工作目录 |
| `--idle-timeout` | `V9_IDLE_TIMEOUT` | 空闲回收秒数,默认 1800,0 关闭 |
| `--max-conn` | `V9_MAX_CONN` | 并发会话数,默认 16 |
| `--allow` | `V9_ALLOW` | 来源 IP/CIDR 白名单,可重复 |
| `--artifact-ttl` | `V9_ARTIFACT_TTL` | 取回过的文件保留小时数,默认 24,0 保留 |
| `--slash-allow` | `V9_SLASH_ALLOW` | 允许的斜杠命令,`*` 全部放行(不安全) |
| `--no-collab` | `V9_NO_COLLAB` | 关闭多 agent 协作 |
| `--no-workspace` | `V9_NO_WORKSPACE` | 不让 agent 访问客户端项目目录 |
| `--host-tools` | `V9_HOST_TOOLS` | 不安全:允许客户端使用 agent 在代理机器上的 shell 和文件工具 |
| `--collab-approve` | `V9_COLLAB_APPROVE` | 被委托的 agent 不再询问权限 |
| `--collab-timeout` | — | 委托任务超时秒数,默认 600 |
| `--max-depth` | `V9_MAX_DEPTH` | 委托嵌套深度,默认 2 |

使用 `install.sh` 安装时,这些参数写在 `/etc/v9-proxy.env` 和 `/etc/v9-proxy.agents`,服务名为 `v9-proxy`。
