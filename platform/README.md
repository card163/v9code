# V9 Platform

V9 Code 的平台端:账号(邮箱密码 / GitHub / Google)、设备绑定、设备之间经平台中继的"点对点"连接。
Rust(axum + sqlx)+ MySQL,单个静态二进制。

```
 控制端 v9-client ──ws──┐                         ┌──ws── 被控端 v9-client(跑 ACP 会话)
                        ▼                         ▼
                 ┌───────────────  v9-platform  ───────────────┐
                 │ /ws/device  在线状态 + 信令                  │
                 │ /ws/tunnel  透明双向转发(逐帧原样)          │──── MySQL
                 └──────────────────────────────────────────────┘
```

- 一个账号可登录多台设备;登录时随请求绑定设备,令牌与设备绑定。
- 只有**同一账号**下的设备才能互相连接。
- 中继是透明的:平台不解析帧内容,ACP 的逐行 JSON-RPC 可以直接跑在隧道上。

## 客户端怎么用

### 1. 账号与设备

账号只来自 **GitHub / Google**(第一次登录自动创建账号);邮箱验证码、手机号验证码登录以后再加。邮箱密码注册/登录的接口还在,但默认关闭(`V9P_PASSWORD_AUTH=false`,返回 403 `password_disabled`),仅供测试和以后复用。

客户端第一次运行时生成并保存一个随机 `client_key`(8–64 位 `A-Za-z0-9._-`)。同一账号 + 同一 `client_key` 永远是同一台设备。登录成功的返回(下面的轮询)里带着令牌和设备:

```json
{"token":"v9p_…","expires_at":"…","user":{…},"device":{"id":"<uuid>",…}}
```

`device` = `{"client_key","name","platform","app_version","kind"?}`;`kind` 为 `client`(桌面端,可被控制,默认)或 `web`(网页,不可被控制)。之后所有请求带 `Authorization: Bearer <token>`。

**头像**:`user.avatar_url` 是服务商给的头像;服务商没给、但有**已验证邮箱**时,是该邮箱的 Gravatar(`d=404`:邮箱没有 Gravatar 时返回 404,客户端显示自己的默认头像)。

### 2. 手机验证码登录

仅大陆手机号。`POST /api/auth/phone/send {"phone"}` 发验证码(返回 `cooldown` 60 秒、`expires_in` 300 秒);`POST /api/auth/phone/verify {"phone","code","device"}` 返回与第三方登录相同的结果。第一次验证成功自动创建账号(昵称「用户8000」,无邮箱)。

规则:6 位、5 分钟有效、错 5 次作废、新码发出后旧码作废;同一号码 60 秒内不能重发、24 小时最多 10 条;按 IP 限流。库里只存验证码的哈希。短信发送失败不会留下记录,可以立刻重试。接口错误码:`code_invalid`、`too_soon`、`rate_limited`、`sms_failed`、`phone_disabled`。

开通:`V9P_SMS_PROVIDER=aliyun` 并配置 `V9P_ALIYUN_ACCESS_KEY_ID/SECRET`、`V9P_ALIYUN_SMS_SIGN`(已审核的短信签名)、`V9P_ALIYUN_SMS_TEMPLATE`(已审核的验证码模板,变量名 `code`)。不配置则关闭。`log` 模式只把验证码写进日志,仅供试用。

### 3. GitHub / Google 登录

桌面端不用起本地回调服务,采用"浏览器授权 + 轮询":

1. `POST /api/auth/oauth/start {"provider":"github"|"google"}` → `{"login_id","url","expires_in"}`
2. 客户端用系统浏览器打开 `url`;用户授权后平台回调页提示"请回到客户端"。
3. 客户端每 1–2 秒 `POST /api/auth/oauth/poll {"login_id","device":{…}}`:
   - `{"status":"pending"}` 继续轮询
   - `{"status":"ok","token",…}` 与密码登录同样的返回,**只取一次**
   - `{"status":"error","message"}` 失败

同一邮箱(第三方已验证)会自动并入已有账号;未验证邮箱的密码账号会被清掉密码和会话后再绑定(防抢注)。`GET /api/auth/providers` 返回哪些登录方式已启用。

### 3. 保持在线(控制通道)

```
GET /ws/device      Authorization: Bearer <token>   (或 ?token=)
```

连上即"在线"。同一设备只保留最新一条连接。平台每 25 秒发 ping,75 秒无任何帧则断开;客户端断线后应指数退避重连。

服务端 → 客户端(JSON 文本帧):

| type | 含义 |
|---|---|
| `hello` | 连接后第一条:`device_id`、账号下所有设备(含 `online`) |
| `presence` | 同账号其他设备上线/下线:`device_id`、`online` |
| `devices.changed` | 设备被改名 / 解绑 / 开关远程控制,重新 `GET /api/devices` |
| `tunnel.incoming` | **有设备要控制你**:`tunnel`、`from`、`from_name`、`purpose`、`ws`、`expires_in` |
| `signal` | 其他设备发来的信令:`from`、`data` |
| `error` | `code`:`bad_json` `missing_to` `device_offline` `unknown_type` |

客户端 → 服务端:`{"type":"ping"}`(回 `pong`);`{"type":"signal","to":"<device_id>","data":{…}}`(`data` 对平台不透明,可用来交换 WebRTC offer/ICE 以便将来升级为真直连,中继作为回退)。

### 4. 控制另一台设备

```
控制端                          平台                           被控端
POST /api/tunnels {"to":B,"purpose":"acp"}
                               ── tunnel.incoming ───────────▶  (控制通道)
◀── {"tunnel":id,"ws":"/ws/tunnel/id"}
连接 /ws/tunnel/{id} ─────────▶ 配对 ◀───────────── 连接 /ws/tunnel/{id}
        ◀══════════════ 逐帧原样双向转发 ══════════════▶
```

- 双方都要在 120 秒内连上 `/ws/tunnel/{id}`(带各自的令牌),否则关闭;先连上的一方可先发数据,平台缓存(上限 1 MiB)。
- 被控端可 `POST /api/tunnels/{id}/reject` 拒绝;任一方 `DELETE /api/tunnels/{id}` 关闭。
- 一方断开:对方先收完已排队的数据,再收到 Close。
- 单帧最大 16 MiB;慢的一方会让对方的发送等待(背压),不会无限堆内存。
- 每账号同时最多 16 条中继。

**与现有 ACP 的对接**:被控端收到 `tunnel.incoming` 后连上隧道,把这条 WebSocket 当作一个 v9-proxy 的客户端连接来服务(`v9-core` 的 `Lines` 抽象正好是"一对行通道",复用现有 proxy 的会话处理即可);控制端把隧道当作 `connect_ws` 的另一种地址使用。这样控制端就能在被控端上看到并操作全部会话。`purpose` 用来区分用途(`acp`、`terminal` …)。

### 5. 设备管理

```
GET    /api/devices                列表(含 online)
PATCH  /api/devices/{id}           {"name"?,"allow_remote"?}  关闭远程控制会立刻结束正在进行的中继
DELETE /api/devices/{id}           解绑:该设备令牌立即失效,连接被切断
GET    /api/tunnels                进行中的中继 + 最近 50 条历史(字节数、结束原因)
GET    /api/me                     当前用户与设备
POST   /api/auth/logout            退出(并切断本设备)
```

### 6. 角色与平台预设连接

用户有两种角色:`user`(普通用户,默认)和 `admin`(系统管理员)。`GET /api/me` 的 `user.role` 带着角色。管理在平台网页上做:管理员登录后页面下方有「系统管理」卡片(用户、模型与推理强度限制、平台连接),桌面客户端里没有管理页。每个接口都由平台检查(非管理员返回 403)。

**第一个管理员**:在 `V9P_ADMINS` 里写邮箱(逗号分隔,账号的邮箱必须已验证),该账号下次登录时升为管理员。之后管理员可以在网页上把别的用户设为管理员。

```
GET   /api/admin/users                 用户列表(角色、是否停用、设备数)
PATCH /api/admin/users/{id}            {"role"?,"disabled"?,"allowed_models"?:[..],"allowed_efforts"?:[..]}
GET   /api/admin/presets               平台预设连接(不返回令牌)
POST  /api/admin/presets               {"name","address","token","agent"?,"enabled"?}
PATCH /api/admin/presets/{id}          同上,令牌为空则保持原值
DELETE /api/admin/presets/{id}
GET   /api/presets                     任何已登录用户:管理员给他的、已启用的预设连接,含 id、name、agent、address、token
WS    /ws/preset/{id}                  经平台转发到预设连接的代理(仅为旧版客户端保留,新版客户端不再使用)
```

- 管理员不能降级或停用自己,平台至少保留一位可用的管理员(`self_lockout`、`last_admin`)。
- **可选的模型和推理强度**:管理员可以给每个用户设两份列表(`allowed_models`、`allowed_efforts`,值或名称都行,不分大小写);空列表是不限制。用户的 `GET /api/me` 带着它们,改动后平台向该用户在线的设备推送 `me.changed`,客户端重新读取。客户端据此隐藏选择器里不允许的项,并把当前不允许的选择自动换成第一个允许的。这是应用里的限制,平台不检查智能体会话里的内容,所以不是安全边界。
- 停用账号:删除它所有的登录令牌、切断在线设备,之后不能再登录(403)。
- 预设连接改动后,平台向所有在线设备推送 `presets.changed`,客户端重新读取。

**客户端的两类连接**:自己添加的(地址、令牌自己填,可编辑)和平台预设的(「连接」页下方「平台提供」列表里选择添加)。预设连接不能编辑,只能测试和移除;平台改了地址、令牌、名称或智能体,客户端自动跟着更新;平台删除或停用后,客户端里的这条连接也会被移除。**平台把地址和令牌直接下发到客户端**(`GET /api/presets`),客户端把它们和用户自己添加的连接一起存在本机的 SQLite(`~/.v9/client.db` 的 `connections` 表),并直接连到代理,不经平台转发。因此管理员给用户的预设,用户的客户端是拿得到令牌的:只把能给用户用的代理放进预设,要收回就停用或换令牌。旧版客户端(0.0.19 及以前)仍经 `wss://平台/ws/preset/{id}` 连接(用自己的平台令牌),平台用保存的令牌连到代理并逐帧转发;`agent`、`depth`、`stats` 参数会转给代理,管理员指定了智能体时以管理员的为准。代理拒绝时:不认识该智能体 404,没有空位 503,令牌或地址有问题则 502。每个用户同时最多 32 条这类转发连接。

## 配置

全部用环境变量(见 [deploy/env.example](deploy/env.example)),也读当前目录的 `.env`。

| 变量 | 说明 |
|---|---|
| `V9P_DATABASE_URL` | `mysql://user:pass@host:3306/db`,必填;启动时自动执行迁移 |
| `V9P_BIND` | 监听地址,默认 `127.0.0.1:8780` |
| `V9P_PUBLIC_URL` | 对外地址(OAuth 回调由它生成),如 `https://platform.example.com` |
| `V9P_TRUST_PROXY` | 在 nginx 后面时设 `true`,信任 `X-Forwarded-For` 的最后一项 |
| `V9P_GITHUB_CLIENT_ID/SECRET` | GitHub OAuth App;回调 `{PUBLIC_URL}/auth/github/callback` |
| `V9P_GOOGLE_CLIENT_ID/SECRET` | Google OAuth 客户端;回调 `{PUBLIC_URL}/auth/google/callback` |
| `V9P_GITHUB_PROXY` / `V9P_GOOGLE_PROXY` | 平台调用该服务商 API 时走的出站代理(`http://` `socks5://`)。**Google 在国内服务器上不可达,必须配** |
| `V9P_SESSION_DAYS` | 令牌有效期,默认 90 |
| `V9P_ADMINS` | 逗号分隔的邮箱;这些(已验证邮箱的)账号登录时成为系统管理员 |
| `V9P_ALLOW_REGISTRATION` | `false` 关闭注册(第一次登录也不再新建账号) |
| `V9P_PASSWORD_AUTH` | 默认 `false`。`true` 才开放邮箱密码注册/登录接口 |

## 开发与测试

```sh
cargo run                                   # 需要 V9P_DATABASE_URL
V9P_TEST_DATABASE_URL=mysql://… cargo test  # 端到端测试(真实 MySQL;不设则跳过)
node tests/ui-smoke.mjs http://127.0.0.1:8780      # 网页冒烟(无头 Chrome);平台开着 V9P_PASSWORD_AUTH=true 时走完整表单流程
node tests/remote-smoke.mjs http://127.0.0.1:8780  # 注册→双设备→中继;要用密码注册,所以平台需 V9P_PASSWORD_AUTH=true(线上默认关闭)
```

## 部署

静态二进制,`./deploy/deploy.sh` 构建(cargo-zigbuild → x86_64-unknown-linux-musl)、上传并重启。

服务器首次初始化:建系统用户 `v9platform`;在 MySQL 建库 `v9platform` 与只授权该库的账号;`/opt/v9-platform/.env`(`root:v9platform`,`640`);安装 [deploy/v9-platform.service](deploy/v9-platform.service);再按 [deploy/nginx.conf.example](deploy/nginx.conf.example) 加反代与 HTTPS(WebSocket 必须透传 `Upgrade`)。

当前线上:`https://v9code.v8.hk`(nginx 站点文件 `/www/server/panel/vhost/nginx/v9code.v8.hk.conf`;证书由 certbot 用 webroot 方式申请,`certbot.timer` 自动续期,续期后自动 reload nginx)。申请证书时要先只放 80 端口的验证站点,有了证书再加 443 段。
OAuth 回调地址:`https://v9code.v8.hk/auth/github/callback`、`https://v9code.v8.hk/auth/google/callback`。

当前线上:`https://v9code.v8.hk`(nginx 站点文件 `/www/server/panel/vhost/nginx/v9code.v8.hk.conf`;证书由 certbot 用 webroot 方式申请,`certbot.timer` 自动续期,续期后自动 reload nginx)。申请证书时要先只放 80 端口的验证站点,有了证书再加 443 段。
OAuth 回调地址:`https://v9code.v8.hk/auth/github/callback`、`https://v9code.v8.hk/auth/google/callback`。

### Google 出站代理

服务器在国内连不上 Google,所以另起一个只给平台用的代理服务 `v9-egress`(mihomo,配置模板 [deploy/egress.config.example.yaml](deploy/egress.config.example.yaml),单元 [deploy/v9-egress.service](deploy/v9-egress.service)):只监听 `127.0.0.1:7891`、要用户名密码、不开 TUN、不改系统代理;节点来自 Clash.Meta 订阅,每小时刷新,自动选最快的节点。平台通过 `V9P_GOOGLE_PROXY=http://v9:密码@127.0.0.1:7891` 使用它;GitHub 直连,不走代理。服务器上其他服务不受影响。

## 安全要点

- 密码 argon2id;令牌 256 位随机,库里只存 SHA-256,可随时吊销;登录对不存在的邮箱也做等时校验。
- 限流:登录(每 IP 30/分钟、每邮箱 10/5 分钟)、注册(每 IP 10/小时)、OAuth 发起/轮询。
- OAuth:`state` 一次性、10 分钟有效;Google 带 PKCE;令牌只经轮询交付一次。
- 网页管理页带严格 CSP(仅同源脚本),不使用 `innerHTML`。
- 令牌写进 URL(`?token=`)可能进入反代日志,能设请求头的客户端请优先用 `Authorization`。

## 已知限制

- 在线状态与中继表在进程内存里,**只能单实例**;要多实例需把 `Hub` 挪到 Redis。
- 平台只做中继,尚未做 NAT 打洞直连;`signal` 通道已为将来升级 WebRTC 留好。
- 邮箱密码账号不发验证邮件(默认关闭;开启后,未验证邮箱的账号在其真实所有者用 GitHub/Google 登录时会被接管,见上)。邮箱/手机验证码登录以后再做。


## Direct connections (NAT traversal)

Remote control starts through the relay and then tries to move to a direct connection between the two
devices, so that traffic takes the shortest path and the platform carries nothing.

1. Once the end-to-end handshake is done, the controlling device finds the addresses it can be reached at
   (its network cards, and the public address a STUN server sees) and sends them to the controlled device
   **inside the encrypted channel**, together with a one-off certificate fingerprint and a secret token.
   The controlled device answers the same way.
2. Both send a few UDP packets to the other's addresses (so their routers let the answers in) and the
   controlling device opens a QUIC connection, which has to present the pinned certificate and the token.
3. When it works, each end sends one last frame through the relay and everything after goes straight; the
   other end keeps the early direct frames until that last relay frame has come, so the encrypted stream
   stays in order. When it does not work (symmetric NATs, UDP blocked), nothing changes: the relay stays.

The platform's part is a STUN server and the list of servers (`GET /api/stun`): set `V9P_STUN_LISTEN`
(e.g. `0.0.0.0:3478`, **UDP**) and `V9P_STUN_SERVERS` (what devices are told to use). Open UDP 3478 in the
firewall *and* the cloud provider's security group. Direct traffic is Noise-encrypted exactly as the
relayed traffic is; the platform never sees keys or content either way. Set `V9_DIRECT=off` in a client's
environment to keep it on the relay. Only IPv4 is tried.

## 头像存储(腾讯云 COS)

账号头像以文件形式存在腾讯云 COS,数据库只存地址。配置 `V9P_COS_BUCKET`、`V9P_COS_REGION`、`V9P_COS_SECRET_ID`、`V9P_COS_SECRET_KEY`(可选 `V9P_COS_BASE_URL`,走 CDN/自定义域名),存储桶需设为「公有读私有写」。不配置则不能上传头像。

- 客户端先把图片裁成正方形并压缩到 100 KB 以内(JPEG),再上传到 `PUT /api/me/avatar`;服务端只收 JPEG/PNG、不超过 100 KB,写入 `avatars/<用户ID>/` 目录,换新头像时删除旧文件。
- 第三方(GitHub/Google)首次注册时,服务端把对方头像下载一份存到 `avatars/<用户ID>/original.*`,并记在 `users.avatar_original`;之后用户换了头像,可用 `DELETE /api/me/avatar` 恢复原头像。老用户第一次换头像时,当时的头像会被记为原头像。
