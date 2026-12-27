# 开发规范

本文档约定 V9 Code 的代码结构与写法。目标：结构清晰、易读、改动范围小、运行流畅。新增或修改代码时请遵守；与本文冲突的旧代码在顺手改动时逐步对齐，不做无关的大范围重写。

## 1. 工程结构

```
crates/
  v9-core/     协议与传输：ACP、RPC、链路、git 封装。不依赖界面。
  v9-proxy/    代理服务（工作区、文件、协作、中继）及 `v9-mock-agent`。
  v9-client/   桌面客户端：状态/逻辑在 lib，窗口在 `ui`，入口在 main.rs。
assets/        图标、安装包与签名脚本
scripts/       开发用脚本（`release.sh`：发版）
docs 与规范    README.md（产品与用法）、DEVELOPMENT.md（本文）
```

依赖方向只能是 `v9-client → v9-core`、`v9-proxy → v9-core`；`v9-core` 不得反向依赖。客户端与代理之间只通过 `v9-core` 里的协议通信。

### v9-client 分层

| 层 | 模块 | 规则 |
|---|---|---|
| 状态与逻辑 | `model/`、`store`、`runtime/`、`local`、`edit`、`complete`、`check`、`update` … | 不引用 `egui`，可以在没有窗口的情况下单元测试 |
| 平台与外部 | `terminal`、`voice`、`mac`、`agenthttp`、`agentterm`、`appctl` | 平台差异用 `#[cfg(target_os)]` 隔离在本模块内 |
| 界面 | `ui/`、`code`、`termview`、`diffview`、`theme`、`icons` | 只画图并收集 `Action`，不直接改状态 |
| 文案 | `i18n` | 所有用户可见文字走 `tr` / `trf` |

例外：`scm/` 把 git 逻辑（`cmd`、`status`、`repo`、`deco`）和源码管理自己的界面（`view`、`dialogs`、`Scm::sidebar/panel`）放在一个目录里；界面文件只调用逻辑文件的方法，逻辑文件不画图（`Deco::color` 只返回颜色）。

界面层可以依赖逻辑层，反过来不行。

悬停提示一律用 `.tip(..)`（`theme::Tip`，黑底白字小号，行距已调好），不直接用 egui 的 `on_hover_text`；`theme::tip_tests` 里有一条测试扫描源码，发现直接调用会失败。

带外框的文本输入框一律用 `theme::input(ui, egui::TextEdit::…)` 添加（所有输入框共用同一圈静态描边和 `INPUT_MARGIN` 内边距；自己要不同内边距的用 `theme::input_with`）；自己画外框、`TextEdit` 用 `.frame(…)` 去掉外框的除外。`theme::tests` 里有一条测试扫描源码，直接 `ui.add(egui::TextEdit::…)` 且没有 `.frame(` 的会让测试失败。

### `ui/` 目录

`ui/mod.rs`（约 580 行）只放 `App`/`Action` 等核心类型、构造和帧循环（`eframe::App`），以及模块声明与重导出。其余按职责分文件：

| 文件 | 内容 |
|---|---|
| `sidebar.rs` | 左侧栏：线程、项目、代码模式资源管理器 |
| `chat.rs` | 对话列：起始页、悬浮输入框、列表容器、消息右键菜单 |
| `messages.rs` | 消息列表：折叠“用时”行、工具调用分组、远处消息占位、编辑框、悬停工具条 |
| `composer.rs` | 输入框：按键、粘贴/拖入、提示行、草稿附件、+ 菜单、语音、活动行 |
| `composer_footer.rs` | 输入框下方：线程所在位置、agent 标记、用量、模式/模型选择、新线程的工作区选择 |
| `panes.rs` | 右侧面板：改动、终端、浏览器、模拟器 |
| `dialogs.rs` | 添加项目、恢复、Agent 提问等对话框 |
| `settings.rs` / `settings_widgets.rs` | 设置窗口与共用控件、关于页 |
| `markdown.rs` | markdown-lite 解析与渲染 |
| `artifact.rs` | 消息里的文件/图片卡片与下载 |
| `document.rs` | 文档预览 |
| `about_menu.rs` | macOS 系统菜单“关于”接入 |
| `actions.rs` / `events.rs` / `send.rs` | 应用 `Action`；后台消息与通知、保存；发送队列与重连 |
| `topbar.rs` / `window.rs` | 顶栏与布局规则；窗口边框与标题栏按钮 |
| `chat_layout.rs` | 消息列表的惰性布局（可见部分真实布局，其余估算） |
| `items.rs` / `menus.rs` / `usage.rs` / `voice_ui.rs` | 单条消息的绘制；选择器与菜单行；用量控件；语音控件 |
| `demo.rs` | 演示模式脚本和它的开关 |
| `widgets.rs` / `diff.rs` / `style.rs` | 共用的小控件（标签、按钮、遮罩、表单行、列表行）；补丁的显示；主题与字体 |
| `draft.rs` / `tabs.rs` / `target.rs` | 正在写的消息（文字、图片、排队）；右侧面板标签的开合；线程的项目与连接 |
| `tests.rs` | `ui` 的测试 |

### `code/` 目录（代码模式）

`code/mod.rs` 放 `CodeView` 的定义与标签页基本操作，并 `pub use` 对外接口；`files`（目录与文件图标）、`openfile`（打开的文件）、`lang`（语言与语法扫描）、`scopes`（块结构：粘性滚动用的作用域、缩进线用的缩进、连续两行以上的 import 区、`#region` / `#endregion` 注释（含 `// region:`、`#pragma region`、`<editor-fold>`；区域也是一种作用域，粘性滚动和面包屑都能看到）、多行块注释的折叠范围，以及「按层级折叠」；不引用 `egui`）、`brackets`（括号配对：按深度着色、光标处的配对框；不引用 `egui`）、`search`（项目内查找替换：遍历文件、各级 `.gitignore`（通配符、`**`、取反）、文件过滤、正则/全词/大小写匹配、保留大小写的替换；用 `regex` 库；不引用 `egui`）、`searchview`（侧栏的搜索面板，样式照 VS Code：开关在输入框内、替换行、文件过滤、带数量的文件行、替换预览）、`gitdiff`（和 git 暂存区版本的逐行差异：新增/修改/删除，边栏竖条和概览标尺用；不引用 `egui`。版本由 `scm::index_text` 在后台线程里用 `git show :./文件` 取，每 5 秒更新一次）、`watch`（和磁盘保持同步：每秒用 `stat` 看一次资源管理器里列过的目录和打开的文件，不起监听线程；目录变了就丢掉列表缓存重读，文件变了就重读或在标签页上提示；不引用外部库）、`symbols`（符号：类、函数、方法、markdown 标题、JSON/YAML 键、TOML 表及其嵌套，单行声明也算，面包屑用；不引用 `egui`）、`defs`（声明：类、接口、枚举、结构体、trait、函数、方法、属性、常量，各带签名、上方的注释和父类/接口/trait 的名字；按文件由 `symbols` 得出，再汇成整个项目的索引 `Index`：后台线程用 `search::project_files` 遍历（遵守 `.gitignore`），按文件的时间和大小复用没变的文件，最多 3 万个文件；不引用 `egui`）、`follow`（名字指向哪里：取光标处的词，看它是 `$this->x`、`Foo::x`、`new Foo`、局部变量还是单独的名字，再用文本里读得出的类型找成员：`$this` / `self`、`new Foo()`、带类型的参数、`$x = Foo::make()`、链上前一个方法的返回类型、属性的类型、`@return` / `@var`，沿父类找；类型不明时列出所有同名成员而不是猜；局部变量只认声明处（赋值、`let`、`as $x`、带类型的参数、形参）；已打开的文件用编辑器里的文本，不用磁盘上的；不引用 `egui`）、`builtins`（语言自带的函数和方法：`assets/builtins/` 下每种语言一个文本文件，每行 `名字¦签名¦说明`，编译进程序；`@Math.max` 这种要通过所有者的名字访问，`Array.map` 这种是某类型值的方法（不知道值的类型，就把有这个名字的类型都列出来，最多 3 个），Rust 宏带 `!`；只在项目里找不到声明时才用；不引用 `egui`；加一种语言：加一个文件、在 `tables` 和 `lang_id` 里各加一行）、`peek`（窗口部分：每帧收取后台索引，路径变了、保存后或每 30 秒重读；指针停在名字上 0.35 秒出悬浮卡片，Cmd+点击跳转、点声明处查找用法；多个定义的列表；F12 / Alt+F12 / Shift+F12；跳转历史，Ctrl+- 返回）、`folds`（折叠：哪些块折叠了，以及折叠后行与行位置的换算、折叠行的指纹；不引用 `egui`。折叠按文件路径记在 `State::code_folds`，每项是开头行号加该行去掉缩进后的文本指纹，打开文件时只恢复指纹仍对得上的块，最多记 200 个文件；`CodeView::fold_memory` 与之同步，窗口每帧末尾写回 `State`。打开的标签页、各自光标、前台标签存在 `State::code_tabs/code_active/code_front`，设置页的四个开关存在 `State::editor`（`EditorOpts`），启动时由 `CodeView::restore_tabs` 恢复，`App::take_code_folds` 每帧同步）、`render`（文本到布局）、`explorer`（文件树）、`tabs`（标签栏）、`editor`（编辑器）、`fileops`（新建/重命名/删除等）、`tests`。

借用技巧：方法里需要“当前文件 + 视图其他字段”时，用 `let file = &mut self.tabs[self.active];` 只借 `tabs` 字段，而不要把文件作为参数传给 `&mut self` 方法；帧内各段共享的局部变量收进一个小结构体（见 `code/editor.rs` 的 `EditorFrame`）。

拆分写法：子模块首行 `use super::*;`，用 `impl App { … }` 扩展 `App`。子模块能直接访问父模块的私有字段，所以不需要为了拆分把字段改成 `pub`。供父模块或兄弟模块调用的方法/函数用 `pub(super)`，不要用 `pub`。

### `model/` 目录（客户端记住的状态）

| 文件 | 内容 |
|---|---|
| `mod.rs` | 只做 `pub use` 重导出（外部仍写 `crate::model::Xxx`）和 `new_id` |
| `connection.rs` | 连接、项目文件夹、额度窗口、本地时间 |
| `item.rs` | 对话里的条目（消息、计划、权限请求…）、一轮改动的文件 |
| `tool.rs` | 用自然语言描述工具调用，以及一组调用的摘要 |
| `thread.rs` | 线程，和写入状态文件时的缓存（只重写变过的线程） |
| `state.rs` | `State`：设置，以及用户对线程/连接/项目的修改（新建、删除、分叉、回退…） |
| `event.rs` | 后端发来的事件 |
| `apply.rs` | 事件如何改变状态：`apply` 只分派，较长的分支各成一个 `on_*` 方法 |
| `terminal.rs` | 终端面板里的一个 shell（vt100 仿真） |

### `runtime/` 目录（与代理通信的后端）

| 文件 | 内容 |
|---|---|
| `mod.rs` | `Cmd` / `Out`（界面与后端之间的消息）、`Backend`（持有 tokio 运行时） |
| `dispatch.rs` | 把命令分派给各线程的任务 |
| `thread.rs` | 一个线程的任务：打开会话，之后处理“窗口的命令”和“代理发来的消息”；状态收在 `ThreadTask`，`select!` 的每个分支只调用一个方法 |
| `session.rs` | 探测代理、列出它的 agent、打开或恢复会话 |
| `side.rs` | 代理的旁路会话：标题与下一条消息的猜测、代码补全 |
| `ext.rs` | 线程请求的、在本机项目上的工作：检查点、diff、还原、shell、取回文件 |
| `emit.rs` | 向界面发消息，并按节奏请求重绘 |

### `scm/` 目录（源码管理）

| 文件 | 内容 |
|---|---|
| `mod.rs` | `RepoView`（一个文件夹的状态字段）和 `Scm`（一个项目的所有文件夹，界面入口） |
| `cmd.rs` | 运行 `git` / `gh` |
| `status.rs` | git 状态的数据：改动、分支、提交、暂存 |
| `deco.rs` | 资源管理器里的 git 标记（颜色与角标） |
| `repo.rs` | 一个文件夹的 git 操作：加载、暂存、提交、同步、发布… |
| `view.rs` | 绘制：分支行、提交框、改动列表、暂存、历史 |
| `dialogs.rs` | 确认框与表单 |

拆分时的可见性：结构体的字段若要被兄弟文件访问，用 `pub(super)`（例如 `Emit`、`Thread::saved`）；只在自己文件里用的函数保持私有。测试放在 `tests.rs`，通过 `use super::*` 访问父模块的私有项。

## 2. 文件与函数规模

- 一个文件只负责一个主题，**不超过约 800 行**（测试除外）。超过就按主题拆成子模块（目录模块 `foo/mod.rs` + 子文件）。目前仍超标、需在下次改动时拆分的见文末待办。
- 单个函数**不超过约 150 行**。绘图函数过长时，把每个区块提成 `fn xxx_section(&mut self, ui, …)` 或独立的小控件函数。
- 参数超过 7 个时，改用参数结构体（clippy `too_many_arguments`），例如 `ChoiceRow`（`ui/menus.rs`）、`TreeCx`（`code/explorer.rs`）、`SourceStyle`（`code/render.rs`）；一个参数若完全由另一个参数决定，就别传（`choice_menu` 的标题由 `kind` 推出）。
- 类型写出来太长（clippy `type_complexity`）时，起一个 `type` 别名并写一句说明（`CdpPending`、`Outcome`）。
- 每个文件顶部写 `//!` 一句话说明用途；公开的类型和函数写 `///` 说明“做什么、何时用”，不复述代码。

## 3. 命名

- 模块、文件、函数、变量 `snake_case`；类型、枚举 `UpperCamelCase`；常量、静态 `SCREAMING_SNAKE_CASE`。
- 函数名用动词（`open_file`、`request_diff`）；返回 `bool` 用 `is_` / `has_`；转换用 `to_` / `from_` / `as_`。
- 常量集中放在文件顶部并写明单位（点、毫秒、字节），不要在绘图代码里散落魔法数字。
- 不用缩写（`cfg`、`mgr`）；通用缩写（`id`、`ctx`、`ui`）除外。

## 4. 界面代码约定（egui）

1. **绘图只收集动作**：控件里向 `actions: &mut Vec<Action>` 推入 `Action`，帧末统一 `apply`。不要在遍历集合时修改同一份状态。
2. **控件做成小函数**：形如 `fn xxx(ui, …, p: &theme::Palette) -> Response/Option<…>`，颜色一律取自 `theme::Palette`，不要写死颜色。
3. **文案**：所有可见文字用 `tr("English text")`，带参数用 `trf`；新增文案同步补 `i18n.rs` 中文表。
4. **状态**：跨帧的临时状态放 `ctx.data` / `Id` 键或 `App` 字段；不要用裸 `static mut`。必须用全局时用 `AtomicBool` / `Mutex` 并写明原因。
5. **控件 ID**：循环内的控件使用 `ui.push_id` / `id_salt`，避免 ID 冲突。

## 5. 性能规范

界面每帧都会运行，原则是：**每帧只做与“可见内容”成正比的工作**。

- **长列表只布局可见部分**：对话列表只对可视区附近（`BAND`）的消息真实布局，其余用估算高度（`estimate_height`），每帧最多测量 `MEASURE_PER_FRAME` 条。新增长列表照此处理，不要一次画出全部。
- **缓存解析结果**：markdown 解析、图片解码、纹理上传结果缓存（见 `cached_blocks`、`pic_texture`、`artifact_texture`），以内容或路径为键，不要每帧重新解析。
- **帧内不阻塞**：磁盘、网络、git、进程调用一律放到后台线程/`runtime`，通过通道回送结果，在 `drain` 中处理；帧循环里不得 `block_on`、同步读大文件或 `sleep`。
- **按需重绘**：没有变化时不 `request_repaint`；动画和延迟刷新用 `request_repaint_after`。
- **少分配**：热路径里避免每帧 `format!` / `clone` 大字符串与 `Vec`；能借用就借用，必要时复用缓冲区。`Arc` 共享只读大数据。
- **锁的范围小**：持锁期间不做 I/O、不调用可能再次加锁的函数。
- **发布构建**：`Cargo.toml` 已设置 `opt-level = 3`、`lto = "thin"`、`codegen-units = 1`、`strip`。性能问题先用 release 构建复现再下结论。

## 6. 错误处理与安全

- 库代码返回 `Result`，错误信息给用户看得懂的一句话；不要在非测试代码里 `unwrap()` / `expect()` 处理可能失败的外部输入（文件、网络、进程输出）。可证明不会失败的 `unwrap` 需要注释原因。
- 界面层的失败以轻提示展示，不要 panic。
- 代理对客户端暴露的路径、命令必须限制在工作区内（见 README 的 Lock-down 一节）；新增文件/进程类接口先做路径规范化与越界检查。
- 密钥、令牌不写入日志，也不提交到仓库。

## 7. 并发

- 异步用 `tokio`；线程间用通道传递消息，优先于共享可变状态。
- 后台任务必须有退出条件（连接关闭、应用退出），不要泄漏任务。
- UI 线程只做轻量工作；macOS 原生调用必须在主线程。

## 8. 测试

- 状态与逻辑层写单元测试，放在同文件 `#[cfg(test)] mod tests`；`ui` 的测试集中在 `ui/tests.rs`。
- 端到端用 `v9-mock-agent`（`v9-proxy`）；需要真实 Agent 的测试标 `#[ignore]`。
- 修 bug 先补能复现的测试。
- 提交前必须通过：

```sh
cargo check --workspace --all-targets
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings   # 现在是零警告：任何新警告都要当场处理
```

## 9. 依赖与提交

- 依赖版本统一写在根 `Cargo.toml` 的 `[workspace.dependencies]`，各 crate 用 `workspace = true`。新增依赖要说明用途，优先选用已有依赖能解决的方案。
- `Cargo.lock` 入库，发布使用 `--locked`。
- 提交信息用一句话说明“做了什么”；重构与功能改动分开提交，重构提交不改变行为。
- 发版用 `scripts/release.sh`，见下面第 10 节；构建的细节（签名、安装包）见 README 的 Releases 一节。

## 10. 发版

发版 = 把版本号升一级、提交 `Release X.Y.Z`、打标签 `vX.Y.Z` 并推送。**标签一推送，GitHub Actions 的 `Release` 工作流就开始为 macOS（Apple 芯片和 Intel）、Linux、Windows 构建客户端和代理，并发布成 GitHub Release**，所以推送之后不能撤回，只能再发一个新版本。这些步骤都由脚本完成：

```sh
scripts/release.sh                 # 补丁号加一：0.0.11 -> 0.0.12
scripts/release.sh minor           # 0.0.11 -> 0.1.0
scripts/release.sh major           # 0.0.11 -> 1.0.0
scripts/release.sh 0.2.0           # 指定版本
scripts/release.sh --dry-run       # 只检查并显示计划，什么都不改
```

选项：`--skip-checks`（跳过检查，只在刚跑过时用）、`--yes`（推送前不再询问）、`-m "说明"`（写进提交信息正文）。

脚本依次做这些事，任何一步失败就停下：

1. **检查工作区**：在 `main` 分支；没有未提交的改动（发版提交里只能有版本号）；不落后于 `origin/main`；标签 `vX.Y.Z` 在本地和远端都还不存在；新版本比当前版本新。
2. **跑检查**：`cargo check`、`cargo clippy -- -D warnings`、`cargo test`，都带 `--locked`。
3. **升版本号**：只改 `Cargo.toml` 的 `[workspace.package]` 里的 `version`，让 cargo 同步 `Cargo.lock`，再用 `--locked` 确认锁文件跟上了；若除这两个文件外还有别的改动就中止并还原。
4. **提交并打标签**：提交信息 `Release X.Y.Z`，标签是轻量标签（和以前的一样）。
5. **推送**：问一句确认，然后先推 `main`，再推标签。最后用 `gh run list` 显示流水线状态（装了 `gh` 的话）。

发版前先把要发的改动提交好；发版之后用 `gh run watch`（或仓库的 Actions 页面）看三个平台是否都构建成功。macOS 的签名、公证和安装包需要的仓库密钥见 README 的 Releases 一节。

脚本里用到的 `awk`、`sort -V` 在 macOS 和 Linux 上都有；改脚本后至少跑 `bash -n scripts/release.sh` 和 `scripts/release.sh --dry-run`。

## 10.5 手机端（`mobile/`）：iOS 与 Android 必须同步

手机端分三部分：`mobile/core`（Rust，两端共用：协议、加密、状态）、`mobile/ios`（Swift）、`mobile/android`（Kotlin）。

- **功能一致**：任何手机端功能（新操作、新入口、新状态）必须在 iOS 和 Android 同一次改动里完成；不允许只做一端。确实无法同时完成时，必须在提交说明里写明缺哪一端以及原因，并在 `mobile/README.md` 的“未同步事项”里登记，下一次改动优先补齐。
- **界面一致**：两端的布局、文案、图标、颜色、交互（点击、长按、菜单项、空状态、错误提示）保持一致。图标和品牌标识（如 Agent 图标）两端用同一套绘制规则，且与桌面端一致。
- **逻辑放在 core**：协议字段、校验、状态合并、去重、权限判断一律写在 `mobile/core`，两端只负责显示和转发操作；不得在 Swift 或 Kotlin 里各写一份业务判断。
- **性能**：轮询结果没有变化时不得刷新界面；列表不使用整页重建；不给每条消息开启文字选择（复制用长按菜单）。
- **验收**：改动后两端都要构建通过（iOS 模拟器 + Android `assembleDebug`），`mobile/core` 测试通过；协议变化时同时升级协议版本号并保证旧版本电脑端仍能使用其余功能。

## 11. 重构清单（待办）

- [x] `code/editor.rs`：`CodeView::editor` 已按“快捷键 / 路径栏 / 查找替换 / 多光标 / 补全按键 / 状态栏 / 小地图 / 文本区”拆成方法，帧内共享的局部变量收在 `EditorFrame`。`text_area` 约 180 行，其中的 egui 闭包还可以再细分。
- [x] `ui/mod.rs` 从 1225 行降到约 580 行：小控件、主题字体、补丁显示、草稿、标签开合、线程目标都已搬出。
- [x] `ui/sidebar.rs::sidebar`（约 205 行）和 `ui/dialogs.rs::add_project_dialog`（约 160 行）已拆成新线程行、搜索框、线程列表、项目分组、底部设置行，以及对话框的标题、名称行、文件夹卡片、按钮等（最长 74 行）。
- [x] `ui/settings.rs` 的 `settings`（约 190 行）和 `settings_connections`（约 190 行）已拆成页眉、导航、页面、连接列表、连接表单等方法（最长 63 行）；“关/开”开关统一用 `toggle_row`。
- [x] `ui/actions.rs::apply` 已拆成 103 行的分派 + `on_*` 方法（最长 20 行）。
- [x] `ui/composer.rs` 的底部状态行已移到 `composer_footer.rs`（`composer.rs` 约 710 行）。
- [x] `composer`、`main_panel`、`item_ui` 已拆小（最长的子函数约 80 行）。做法见下方“长函数的拆法”。
- [x] `scm`、`model`、`runtime` 已按主题拆成目录（最大的文件 `scm/view.rs` 约 420 行）；`State::apply` 和 `run_thread` 已拆成分派 + 小方法。
- [x] `code/editor.rs::text_area`（约 180 行 → 133 行）和 `terminal.rs::show`（约 450 行）已拆小：编辑器抽出行号栏、选区跟踪、补全更新、Alt+点击加光标；终端按 `Frame`（滚轮、鼠标、右键菜单、键盘、退出提示）和 `Scene`（单元格、光标、滚动条）分段，最长的 `cells` 120 行。
- [ ] 仍超过 150 行、但本质是数据表的函数，暂不拆：`i18n.rs::zh`（中文翻译表，约 455 行的 `match`）、`icons.rs::paint`（每个图标一个分支，约 350 行）。`v9-proxy/src/bin/mock_agent.rs::main`（约 153 行）是测试用的脚本代理，略超。
- [x] `cargo clippy --workspace --all-targets -- -D warnings` 在 macOS 上零警告。Windows / Linux 的 `#[cfg]` 分支本机检查不了（TLS 依赖要 Windows SDK 头文件），由发布流程的构建把关。
- [x] `v9-core` 没用到的 `base64` 依赖已去掉（`Cargo.toml` 和 `Cargo.lock` 同步，`--locked` 构建通过）。

### 长函数的拆法（本次重构沿用的做法）

1. **按“区块注释”切**：长函数里原有的 `// ---- xxx` 或整段注释就是天然边界，每段提成一个方法，名字取自注释。
2. **帧内共享的局部变量收进小结构体**（`EditorFrame`、`BoxFrame`、`MessageList`），各段通过它传递；输出（如 `go`、`pick_files`）也放进去，不要用一串 `&mut bool` 参数。
3. **借用冲突**：持有 `self.state` 里某个线程的引用（`t`）时，不能再调用 `&mut self` 方法；此时让子结构体只借需要的字段（`MessageList` 持有 `&mut self.heights`、`&mut self.chat_stats`），逐字段借用互不冲突。
4. **带分支的 `match`**：每个分支提成 `fn xxx_card(ui, …)`，`match` 里只剩分派。
5. **不改逻辑的验证**：拆完用“新旧文件按行去缩进后做多重集合差”确认只有改名/签名/调用变了；`cargo test --workspace` 全绿；`clippy -D warnings` 通过。
6. **异步任务**：任务里互相引用的闭包（`prompt`、`handle`）改成一个状态结构体的方法（`runtime/thread.rs` 的 `ThreadTask`）；`select!` 的分支里只留一行调用，`continue` 变成方法里的 `return`。
7. **事件归约**：`match event` 里每个超过十行的分支提成 `on_xxx(&mut self, thread: &str, …)`，其余短分支留在 `match` 里（`model/apply.rs`）。
8. **clippy 的建议要核对等价性再采纳**：`min().max()` → `clamp()` 只在输入不是 NaN、下限不大于上限时等价；`for k in a..b` 改迭代器时要看原来的范围会不会越界 panic；`sort_by(|a, b| key(a).cmp(&key(b)))` 的键要分配内存时用 `sort_by_cached_key`（每个元素只算一次键）。拿不准的改写，临时写一个“新旧实现对随机输入逐一比对”的测试，跑完再删。
