# V9 手机端推送凭据申请与配置指南

适用于本仓库的 SwiftUI、Kotlin 客户端与 Rust 平台服务。配置核对日期为 2026-12-26。

V9 的 iOS 客户端直连 Apple APNs，Android 客户端使用 Firebase Cloud Messaging（FCM HTTP v1）。两个渠道可以单独启用。只配置 iOS 时无需创建 Firebase 项目，也无需把 Apple 私钥上传到 Firebase。

## 1. 先确认需要哪些文件

| 项目 | 从哪里取得 | 放在哪里 |
| --- | --- | --- |
| Apple Team ID、Key ID、APNs 环境 | Apple Developer | 平台服务环境文件 |
| Apple APNs 私钥 `.p8` | Apple Developer 的 Keys | 仅平台服务器 |
| Android 应用配置 `google-services.json` | Firebase 项目设置中的 Android 应用 | 本地提取 4 个构建参数 |
| Google 服务账号 JSON，含 `private_key` | Google Cloud 的 IAM 和管理 | 仅平台服务器 |

**服务器的两份私钥文件都不要发到聊天、提交 Git、放入 App 或上传到公开目录。** 手机的设备令牌由系统在用户授权后签发，管理员无需手工申请。

当前 iOS Bundle ID 和 Android applicationId 都是 `hk.v8.v9.mobile`。Android 的 Kotlin 命名空间 `hk.v8.v9` 不能用来注册 Firebase 应用。若 Apple 提示标识已被占用，先确认选中了持有该标识的开发团队。若确实要更换标识，必须同步修改 Xcode 的 Bundle ID、Apple App ID 和 `platform/src/push/provider.rs` 的 `apns-topic`，并重新签名。

## 2. iOS 申请 APNs

### 2.1 开启应用推送能力

1. 使用有 Apple Developer Program 权限的账号登录 [Apple Developer](https://developer.apple.com/account/)，选择应用所属团队。建议由 Account Holder 或 Admin 操作。
2. 打开 **Membership details**，记录 10 位 **Team ID**。它对应 `V9P_APNS_TEAM`。
3. 打开 [Identifiers](https://developer.apple.com/account/resources/identifiers/list)，搜索 `hk.v8.v9.mobile`。已有就打开它。没有则点击 **+ → App IDs → App**，填写描述，选择 **Explicit**，输入完整 Bundle ID。
4. 勾选 **Push Notifications**，保存或注册。使用手动签名时，重新生成包含该能力的 provisioning profile。使用自动签名时，让 Xcode 更新描述文件。

### 2.2 创建 APNs 签名密钥

1. 打开 [Keys](https://developer.apple.com/account/resources/authkeys/list)，点击 **+**，填写易辨认的名称，例如 `V9 Mobile Sandbox`。
2. 选择 **Apple Push Notifications service (APNs)**，点 **Configure**。按下表选择环境。若可选 **Topic Specific**，建议只授权 `hk.v8.v9.mobile`。使用 **Team Scoped** 时请确认团队范围符合管理要求。
3. 保存配置，点击 **Continue → Register**，记录 **Key ID**，对应 `V9P_APNS_KEY_ID`。
4. 点击 **Download** 下载 `AuthKey_XXXXXXXXXX.p8`。Apple 只提供一次下载机会，请立即存入受控密钥库。若已有可用且权限匹配的密钥，可直接使用。不要为了本次配置撤销其他应用正在使用的密钥。

| 安装方式 | Apple 推送环境 | 平台变量 V9P_APNS_ENV | V9 登记通道 |
| --- | --- | --- | --- |
| Xcode Debug 开发签名真机 | Sandbox / Development | `sandbox` | `apns_dev` |
| TestFlight、App Store 正式分发 | Production | `production` | `apns` |

**每个 V9 平台进程当前只启用一种 APNs 环境。** 建议测试和正式平台分开。以最终签名包的 `aps-environment` 为准，V9 同时依据编译时 DEBUG 条件选择登记通道。自定义签名时两者须匹配。

### 2.3 配置 Xcode

1. 从仓库根目录执行 `bash mobile/build.sh aarch64-apple-ios`，然后打开 [V9Mobile.xcodeproj](ios/V9Mobile.xcodeproj)。
2. 选择 **TARGETS → V9Mobile → Signing & Capabilities**，选中上述 Team，检查 Bundle Identifier 和签名状态。
3. 确认存在 **Push Notifications**。若缺失，点 **+ Capability** 添加。项目已有 [V9Mobile.entitlements](ios/V9Mobile.entitlements)，其中的 `aps-environment` 使用构建变量 `V9_PUSH_ENV`。
4. 安装到签名真机。当前发送的是可见提醒，无需为此开启静默后台刷新。未签名构建只能检查代码，不能证明推送可达。

官方说明见 [Team ID](https://developer.apple.com/help/glossary/team-id/)、[启用应用能力](https://developer.apple.com/help/account/identifiers/enable-app-capabilities/)、[创建 APNs 私钥](https://developer.apple.com/help/account/keys/create-a-private-key/) 和 [APNs 令牌认证](https://developer.apple.com/documentation/usernotifications/establishing-a-token-based-connection-to-apns)。

## 3. Android 申请 Firebase 客户端配置

1. 登录 [Firebase 控制台](https://console.firebase.google.com/)，选择已有项目或创建项目。记录项目 ID。测试和正式环境建议使用独立项目。
2. 在 **项目设置 → 常规 → 您的应用** 中添加 Android 应用。包名输入 `hk.v8.v9.mobile`，注册后下载 **google-services.json**。已注册的应用也可以在此重新下载配置。
3. 打开文件，在 `client` 数组中找到 `client_info.android_client_info.package_name` 等于 `hk.v8.v9.mobile` 的那一项。下表中的 `client` 均指该项。多应用项目不要直接取第一项。

| V9 构建变量 | google-services.json 对应字段 | 格式示例 |
| --- | --- | --- |
| `V9_FCM_APP_ID` | `client.client_info.mobilesdk_app_id` | `1:123456789012:android:abcdef...` |
| `V9_FCM_SENDER_ID` | `project_info.project_number` | `123456789012` |
| `V9_FCM_API_KEY` | `client.api_key[].current_key` 中适用于本应用的 API Key | `AIza...` |
| `V9_FCM_PROJECT_ID` | `project_info.project_id` | `v9-example` |

4. V9 的 [build.gradle](android/build.gradle) 直接读取 Gradle 属性。将下面四行合并进构建电脑用户目录的 `~/.gradle/gradle.properties`，保留原有其他配置。值不加引号。只复制 JSON 文件到 Android 工程不会启用当前构建。

```properties
V9_FCM_APP_ID=替换为mobilesdk_app_id
V9_FCM_SENDER_ID=替换为project_number
V9_FCM_API_KEY=替换为客户端current_key
V9_FCM_PROJECT_ID=替换为project_id
```

5. 从仓库根目录重新构建并安装。项目所需的 JDK、Gradle、SDK 和 NDK 版本见 [移动端构建说明](README.md)。

```bash
bash mobile/build.sh aarch64-linux-android
gradle -p mobile/android assembleDebug
```

调试包位于 `mobile/android/build/outputs/apk/debug/V9Mobile-debug.apk`。请选择有可用 Google Play 服务且能连接 FCM 的 Android 设备。没有 Google Play 服务的设备需要另行接入厂商推送。Android 13 及以上需允许通知，并确认「团队动态」通知频道没有被关闭。

官方说明见 [Firebase Android 应用注册](https://firebase.google.com/docs/android/setup) 和 [配置字段映射](https://developers.google.com/android/guides/google-services-plugin)。

## 4. 申请 FCM 服务端发送权限

1. 打开 [Google Cloud 控制台](https://console.cloud.google.com/)，选择与第 3 节相同的项目。核对 **Project ID**，不要只看显示名称。
2. 进入 [Firebase Cloud Messaging API](https://console.cloud.google.com/apis/library/fcm.googleapis.com)，确认 API 已启用。V9 使用 HTTP v1，无需旧版 Server Key。
3. 打开 [IAM 和管理 → 服务账号](https://console.cloud.google.com/iam-admin/serviceaccounts)，创建专用服务账号，例如 `v9-push-sender`。把权限授予该服务账号，而非个人账号。
4. 在目标项目授予包含 `cloudmessaging.messages.create` 的最小权限自定义角色，或使用 **Firebase Cloud Messaging API Admin**（`roles/firebasecloudmessaging.admin`）。无需授予项目 Owner 或 Editor。
5. 进入该服务账号的 **密钥 → 添加密钥 → 创建新密钥 → JSON → 创建**。下载后放入受控密钥库。文件应包含 `project_id`、`client_email` 和 `private_key`。V9 直接使用这里的 `project_id` 作为发送目标，必须与 Android 配置一致。
6. 若组织禁止创建服务账号密钥，请联系云管理员。当前 V9 读取 JSON 私钥，不支持直接替换为工作负载身份。不要自行关闭组织安全策略。

官方说明见 [FCM HTTP v1 鉴权](https://firebase.google.com/docs/cloud-messaging/auth-server)、[IAM 角色权限](https://docs.cloud.google.com/iam/docs/roles-permissions/firebasecloudmessaging) 和 [服务账号密钥管理](https://cloud.google.com/iam/docs/keys-create-delete)。

## 5. 在平台服务器配置两条通道

以下按仓库自带的 [systemd 服务](../platform/deploy/v9-platform.service) 编写，运行用户和组为 `v9platform`。自定义部署请替换路径和服务名。只启用一个渠道时省略另一组文件与变量。

### 5.1 安装私钥

通过受控文件传输将密钥送到服务器的私有暂存目录。以下命令在服务器执行，请先替换源文件路径。不要把私钥内容粘贴到终端命令或日志。

```bash
sudo install -d -o root -g v9platform -m 0750 /etc/v9-platform/secrets
sudo install -o root -g v9platform -m 0640 /安全暂存目录/AuthKey_XXXXXXXXXX.p8 /etc/v9-platform/secrets/apns.p8
sudo install -o root -g v9platform -m 0640 /安全暂存目录/服务账号.json /etc/v9-platform/secrets/firebase-service-account.json
sudo -u v9platform test -r /etc/v9-platform/secrets/apns.p8 && echo 'APNs 文件可读'
sudo -u v9platform test -r /etc/v9-platform/secrets/firebase-service-account.json && echo 'FCM 文件可读'
```

### 5.2 合并环境变量

参考 [env.example](../platform/deploy/env.example)，使用 `sudoedit /opt/v9-platform/.env` 修改服务实际读取的文件。**不要覆盖已有的数据库、短信和登录配置。** 同名变量只保留一份。以下为开发测试环境示例。

```dotenv
V9P_APNS_ENV=sandbox
V9P_APNS_TEAM=替换为Apple团队ID
V9P_APNS_KEY_ID=替换为Apple密钥ID
V9P_APNS_KEY_FILE=/etc/v9-platform/secrets/apns.p8
V9P_FCM_SERVICE_FILE=/etc/v9-platform/secrets/firebase-service-account.json
```

上线 TestFlight 或 App Store 时使用 `V9P_APNS_ENV=production` 和获准访问生产环境的密钥。这里填的是服务器文件路径，不能填本机下载目录。

### 5.3 重启并检查

先确认已部署含推送代码的新版平台，做好数据库备份。服务启动时自动执行迁移，包括 `0013_mobile_notifications.sql`。重启会打断现有连接，请在合适的维护窗口执行。

```bash
sudo systemctl restart v9-platform
sudo systemctl is-active v9-platform
sudo journalctl -u v9-platform --since '10 minutes ago' --no-pager | grep -E 'mobile push providers|push disabled|push delivery|push queue'
```

启动日志 `mobile push providers` 应包含预期的 `apns_dev` 或 `apns`，以及 `fcm`。加载成功只代表程序读到了配置。服务商是否接受凭据需要实际投递验证。

服务器应保持时间同步，允许通过 TCP 443 访问当前环境的 `api.sandbox.push.apple.com` 或 `api.push.apple.com`、`oauth2.googleapis.com` 和 `fcm.googleapis.com`。Apple 链路须支持 HTTP/2。

## 6. 真机验收清单

1. 用测试账号 A 在手机登录目标平台，进入 **我的 → 允许通知并登记此设备**，同意系统权限。确认后台通知状态为「已开启」。
2. 将应用切到后台或锁屏，保持联网。Android 测试时不要在系统设置中强行停止应用。
3. 用同一团队的账号 B 在事项中通过成员菜单提及 A，或向 A 管理的团队发起入队申请。不要用 A 自己触发自己的通知。
4. 确认锁屏收到对应类别提醒，未显示会话正文。点通知进入「消息」。进程已退出时需重新登录。
5. 在 A 的手机关闭通知或成功退出，再由 B 触发新事件，确认新通知停发。分别在 iOS 和 Android 记录结果。

## 7. 常见故障

| 现象 | 优先检查 |
| --- | --- |
| 「此构建未配置推送服务」 | Android 四项 Gradle 属性是否齐全，是否重新打包安装 |
| 「设备已登记，平台尚未启用推送」 | 服务是否加载正确环境文件，密钥是否可读，Debug 与生产通道是否混用。修复后重启并重新登记 |
| iOS 无法注册通知 | 开发团队、App ID、Push Notifications 能力、描述文件和最终签名权限 |
| APNs 拒绝或长期重试 | 核对 Team ID 和 Key ID 是否填反、私钥所属团队、密钥环境、Bundle ID 和服务器时间 |
| Android 有前台消息但后台无通知 | 检查 Play 服务、系统权限、通知频道、Firebase 项目一致性、API 是否启用和服务账号权限 |
| 只有部分团队事件收到 | 静默同步不会发通知。普通评论取决于订阅，明确提及和审批有对应收件人 |
| 日志出现 Retry 或 Invalid | Retry 表示延迟重试，队列最多保留 15 分钟。Invalid 表示已清理失效登记，请在手机重新登记 |

轮换密钥时先安装新文件、更新变量并重启，待两端真机验证通过后再撤销旧密钥。若发现泄露，应立即按组织应急流程吊销并替换。排查问题时只分享脱敏状态和错误类型，不要分享私钥、设备令牌或完整环境文件。
