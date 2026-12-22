//! Interface language: English and Chinese, chosen by the user or, when unset, by the system.
//!
//! Strings are looked up by their English text, so a missing translation falls back to English
//! and never shows a blank.

use std::sync::atomic::{AtomicU8, Ordering};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    En,
    Zh,
}

static CURRENT: AtomicU8 = AtomicU8::new(0);

impl Lang {
    pub fn code(self) -> &'static str {
        match self {
            Lang::En => "en",
            Lang::Zh => "zh",
        }
    }
}

/// Maps a locale tag such as `zh-Hans-CN`, `zh_TW.UTF-8` or `fr-FR` to a supported language.
/// Anything that is not Chinese is English.
pub fn from_locale(tag: &str) -> Lang {
    let lower = tag.trim().to_ascii_lowercase();
    let primary = lower.split(['-', '_', '.', '@']).next().unwrap_or("");
    if primary == "zh" { Lang::Zh } else { Lang::En }
}

/// The saved preference ("en", "zh" or "" for automatic), resolved against the system locale.
pub fn resolve(preference: &str, system_locale: Option<&str>) -> Lang {
    match preference {
        "en" => Lang::En,
        "zh" => Lang::Zh,
        _ => system_locale.map(from_locale).unwrap_or(Lang::En),
    }
}

pub fn system_locale() -> Option<String> {
    sys_locale::get_locale()
}

pub fn set(lang: Lang) {
    CURRENT.store(lang as u8, Ordering::Relaxed);
}

pub fn current() -> Lang {
    if CURRENT.load(Ordering::Relaxed) == 1 { Lang::Zh } else { Lang::En }
}

/// Applies a saved preference to the running app.
pub fn apply(preference: &str) -> Lang {
    let lang = resolve(preference, system_locale().as_deref());
    set(lang);
    lang
}

/// The text in the current language, or the English text when there is no translation.
pub fn tr(text: &str) -> &str {
    match current() {
        Lang::En => text,
        Lang::Zh => zh(text).unwrap_or(text),
    }
}

/// An address problem found by `v9_core::link::check_address`, in the current language.
pub fn address_error(e: &str) -> String {
    match e.strip_prefix("the address needs a port after the colon, like ") {
        Some(example) => trf("The address needs a port after the colon, like {}", &[example]),
        None => e.to_string(),
    }
}

/// Like [`tr`] for a template with `{}` placeholders, filled in order.
pub fn trf(template: &str, args: &[&str]) -> String {
    let mut out = String::new();
    let mut args = args.iter();
    let mut rest = tr(template);
    while let Some(i) = rest.find("{}") {
        out.push_str(&rest[..i]);
        out.push_str(args.next().copied().unwrap_or(""));
        rest = &rest[i + 2..];
    }
    out.push_str(rest);
    out
}

fn zh(text: &str) -> Option<&'static str> {
    Some(match text {
        "Copied" => "已复制",
        "Copy code" => "复制代码",
        "Testing…" => "测试中…",
        "New thread (Cmd+N)" => "新建线程 (Cmd+N)",
        "New thread" => "新建线程",
        "Connection and project for new threads" => "新线程使用的连接和项目",
        "Connection" => "连接",
        "Project" => "项目",
        "No project" => "无项目",
        "Add a connection to begin" => "先添加一个连接",
        "Search threads" => "搜索线程",
        "Chats" => "聊天",
        "Pin" => "置顶",
        "Unpin" => "取消置顶",
        "Edit" => "编辑",
        "Edit project" => "编辑项目",
        "Show in Finder" => "在 Finder 中显示",
        "Remove project" => "移除项目",
        "Toggle sidebar (Cmd+B)" => "显示/隐藏侧栏 (Cmd+B)",
        "Back" => "后退",
        "Forward" => "前进",
        "More" => "更多",
        "Export conversation" => "导出对话（复制为 Markdown）",
        "Delete thread" => "删除线程",
        "Settings" => "设置",
        "About Us" => "关于我们",
        "Version" => "版本号",
        "Author" => "作者",
        "Technology" => "技术框架",
        "Desktop client for coding agents" => "编程智能体桌面客户端",
        "Core application logic" => "实现客户端核心逻辑",
        "Desktop windows and interface" => "构建桌面窗口和用户界面",
        "Asynchronous tasks and network I/O" => "处理异步任务和网络通信",
        "Agent Client Protocol for communicating with coding agents" => "通过 Agent Client Protocol 与编程智能体通信",
        "Settings (Cmd+,)" => "设置 (Cmd+,)",
        "Hide terminal" => "隐藏终端",
        "Terminal" => "终端",
        "Browser" => "浏览器",
        "iOS Simulator" => "iOS 模拟器",
        "Reload" => "刷新",
        "Type a URL" => "输入网址",
        "Boot a simulator" => "启动模拟器",
        "Starting the browser…" => "正在启动浏览器…",
        "Booting…" => "正在启动…",
        "The agent can install and run your app here." => "智能体可以在这里安装并运行你的 App。",
        "Type a URL above, or ask the agent to open a page." => "在上方输入网址，或让智能体打开页面。",
        "No simulator is running. Boot one to start." => "没有运行中的模拟器，点击启动。",
        "Starting a shell…" => "正在启动 shell…",
        "Send a message first: the shell runs on the machine the agent runs on." => "请先发送一条消息：shell 运行在智能体所在的机器上。",
        "Restart" => "重启",
        "Changes" => "更改",
        "Checkpoint" => "检查点",
        "Refresh changes" => "刷新更改",
        "Send a message first: changes are read from the machine the agent runs on." => "请先发送一条消息：更改从智能体所在的机器读取。",
        "Since the latest checkpoint" => "自最近的检查点",
        "Since the last commit (HEAD)" => "自上次提交 (HEAD)",
        "A checkpoint" => "一个检查点",
        "Restore files to this point" => "将文件恢复到此处",
        "No changes." => "没有更改。",
        "Restore files?" => "恢复文件？",
        "Edited files are rewritten and files created since are deleted. A safety checkpoint is taken first, so this can be undone." => "已编辑的文件会被改写，之后新建的文件会被删除。恢复前会先建立一个安全检查点，因此可以撤销。",
        "Minimize" => "最小化",
        "Maximize" => "最大化",
        "Restore" => "恢复",
        "Your choice will be sent after this turn." => "点击选项后，将在本轮结束时发送。",
        "Cancel" => "取消",
        "Question {} of {}" => "第 {} 个，共 {} 个",
        "Previous question" => "上一题",
        "Next question" => "下一题",
        "Collapse question" => "收起问题",
        "Expand question" => "展开问题",
        "Enter your answer" => "输入你的回答",
        "Insert file path" => "插入文件路径",
        "Skip and submit" => "跳过并提交",
        "Submit answer" => "提交回答",
        "Go back" => "返回",
        "Custom answer · Shift+Enter or Ctrl+Enter for a new line" => "自定义回答 · Shift+Enter 或 Ctrl+Enter 换行",
        "Send" => "发送",
        "What should we build?" => "想做点什么？",
        "Add a connection first: the proxy address and its access token." => "请先添加连接：代理地址和它的访问令牌。",
        "Add a connection" => "添加连接",
        "Terminal: a shell on the agent's machine" => "终端：智能体机器上的 shell",
        "Changes: what the agent changed in the project" => "更改：智能体在项目中改了什么",
        "Jump to latest" => "回到最新",
        "Downloading the voice model {}%" => "正在下载语音模型 {}%",
        "nothing was recorded: the microphone is silent or not allowed for this app" => "没有录到声音：麦克风静音，或没有授权给本应用",
        "no microphone found" => "没有找到麦克风",
        "Listening. Let go to finish" => "正在听，松开结束",
        "Hold to dictate" => "按住听写",
        "Dictation settings" => "听写设置",
        "Microphone" => "麦克风",
        "System default" => "系统默认",
        "Default" => "默认",
        "Auto" => "自动",
        "Hold to record" => "按住录音",
        "Open microphone settings" => "打开麦克风设置",
        "System Settings > Privacy & Security > Microphone: turn on V9 Code, then try again. Or pick another microphone in the menu next to the buttons." => "请在“系统设置 › 隐私与安全性 › 麦克风”里打开 V9 Code，然后重试；也可以在按钮旁的菜单里换一个麦克风。",
        "Settings > Privacy & security > Microphone: turn on microphone access and \"Let desktop apps access your microphone\", then try again. Or pick another microphone in the menu next to the buttons." => "请在“设置 › 隐私和安全性 › 麦克风”里打开“麦克风访问”和“允许桌面应用访问你的麦克风”，然后重试；也可以在按钮旁的菜单里换一个麦克风。",
        "Check that the microphone is not muted and is the input chosen in your system's sound settings, or pick another one in the menu next to the buttons." => "请检查麦克风没有被静音，并且是系统声音设置里选中的输入设备；也可以在按钮旁的菜单里换一个麦克风。",
        "Connection lost. Reconnecting to the same session…" => "连接中断，正在恢复原会话…",
        "Connection lost. It reconnects on your next message." => "连接已断开，发下一条消息时会自动重连。",
        "Agent for this thread" => "这个线程使用的智能体",
        "Agent" => "智能体",
        "Transcribing…" => "正在识别…",
        "Listening. Click to finish" => "正在听，点击结束",
        "Voice input, sent when you finish" => "语音输入，说完自动发送",
        "Dictate" => "听写",
        "Dictation language" => "听写语言",
        "Detect language" => "自动识别语言",
        "Voice input failed: {}" => "语音输入失败：{}",
        "Ask anything. Shift+Enter or Ctrl+Enter for a new line." => "随便问点什么。Shift+Enter 或 Ctrl+Enter 换行。",
        "Stop" => "停止",
        "Send (Enter)" => "发送 (Enter)",
        "Done" => "完成",
        "Connections" => "连接",
        "Each connection is a V9 proxy address plus its access token." => "每个连接由一个 V9 代理地址和它的访问令牌组成。",
        "Remove" => "移除",
        "Test" => "测试",
        "Address" => "地址",
        "Access token" => "访问令牌",
        "Agent name (optional)" => "智能体名称（可选）",
        "Edit connection" => "编辑连接",
        "Save" => "保存",
        "Default agent" => "默认智能体",
        "Looking for agents…" => "正在获取可用智能体…",
        "Could not list the agents ({}); type a name instead." => "无法获取智能体列表（{}），可手动输入名称。",
        "This proxy does not list its agents; type a name instead." => "该代理不提供智能体列表，可手动输入名称。",
        "Home server" => "家里的服务器",
        "Token" => "令牌",
        "Hide" => "隐藏",
        "Show" => "显示",
        "The proxy's default agent" => "代理的默认智能体",
        "Add connection" => "添加连接",
        "Projects" => "项目",
        "A project is a directory on the machine the agent runs on." => "项目是智能体所在机器上的一个目录。",
        "Add a project" => "添加项目",
        "Name (optional)" => "名称（可选）",
        "Directory" => "目录",
        "Add project" => "添加项目",
        "Appearance" => "外观",
        "Language" => "语言",
        "Editor" => "编辑器",
        "Agents" => "智能体",
        "Let agents operate the app" => "允许智能体操作软件",
        "The agent can look at the window (the thread, panes, project and open files), switch panes and threads, open project files in the editor and fill the message box. It cannot send messages, change settings or delete anything. On by default." => "智能体可以查看窗口（当前线程、面板、项目和已打开的文件）、切换面板和线程、在编辑器里打开项目文件、往输入框里填写文字；不能发送消息、改设置或删除任何东西。默认开启。",
        "Let agents make network requests" => "允许智能体发起网络请求",
        "The agent can send web requests from this computer (to your servers, your intranet, any site) and read the answers. The first request to each host asks; anything that changes data always asks. On by default." => "智能体可以从这台电脑发起网络请求（访问你的服务器、内网或任意网站）并读取返回内容。对每个主机的第一次请求会先询问；会修改数据的请求每次都会询问。默认开启。",
        "Allow this host for this thread" => "本线程允许此主机",
        "Let agents use the terminal" => "允许智能体使用终端",
        "The agent can read the terminal panel and type into it, press keys and wait for output, to drive ssh, vim, a REPL or a dev server with you. Every typing asks you first, and you can step in at any time. On by default." => "智能体可以读取终端面板、向其中输入、按键并等待输出，和你一起操作 ssh、vim、交互式命令行或开发服务。每次输入前都会先问你，你也可以随时接手。默认开启。",
        "Predict code with the agent" => "用智能体预测代码",
        "Greys in the code the agent expects after the caret while you type; Tab takes it, Esc dismisses it. Needs a connected agent, and sends the code around the caret to it." => "输入时用灰色显示智能体预测的后续代码，Tab 接受，Esc 忽略。需要已连接的智能体，并会把光标前后的代码发给它。",
        "Off" => "关",
        "On" => "开",
        "System" => "跟随系统",
        "Light" => "浅色",
        "Dark" => "深色",
        "Binary file" => "二进制文件",
        "Search code" => "搜索代码",
        "Review changes" => "查看代码变更",
        "Check commit history" => "查看提交记录",
        "Run Git" => "执行 Git 操作",
        "Inspect project files" => "查看项目目录",
        "Read files" => "查看文件内容",
        "Edit files" => "编辑文件",
        "Run tests" => "运行测试",
        "Check code" => "检查代码",
        "Build project" => "构建项目",
        "Run project script" => "运行项目脚本",
        "Run Python script" => "运行 Python 脚本",
        "Run JavaScript" => "运行 JavaScript 脚本",
        "Request web content" => "获取网页内容",
        "Ask for a choice" => "等待选择",
        "Inspect browser" => "查看浏览器页面",
        "Use terminal" => "操作终端",
        "Delete files" => "删除文件",
        "Move files" => "移动文件",
        "Run shell command" => "执行终端命令",
        " · {} steps" => " · {} 步",
        "Read {} to understand the current implementation" => "查看 {}，了解现有实现",
        "Edit {} to apply the requested changes" => "编辑 {}，落实本次修改",
        "Search {} for matching code" => "搜索 {}，定位相关代码",
        "Check {} for errors" => "检查 {}，排查代码错误",
        "Run tests for {} to check for regressions" => "运行 {} 的测试，检查改动是否影响已有功能",
        "Review changes in {} to verify the edits" => "对比 {} 的改动，核对修改范围",
        "Search code to locate the relevant implementation" => "搜索代码，定位相关实现",
        "Read files to understand the current implementation" => "查看文件内容，了解现有实现",
        "Inspect the project layout to locate relevant files" => "查看项目目录，定位相关文件",
        "Review changes to verify what was modified" => "对比代码变更，核对修改范围",
        "Check commit history to trace earlier changes" => "查看提交记录，追溯之前的改动",
        "Check code for compilation or lint errors" => "检查代码，排查编译或静态检查错误",
        "Run tests to check for regressions" => "运行测试，检查改动是否影响已有功能",
        "Build the project to verify it compiles" => "构建项目，验证能否正常编译",
        "Edit files to apply the requested changes" => "编辑文件，落实本次修改",
        "Build {} to verify it compiles" => "构建 {}，验证能否正常编译",
        "Thinking" => "思考中",
        "Permission requested" => "请求权限",
        "Plan" => "计划",
        "The agent could not restore the earlier session, so this is a new one: it does not remember the messages above." => "智能体无法恢复之前的会话，这是一个新会话：它不记得上面的消息。",
        "The connection closed." => "连接已关闭。",
        "Stopped." => "已停止。",
        "This thread's connection was removed." => "此线程的连接已被移除。",
        "connecting…" => "连接中…",
        "working…" => "工作中…",
        "connected" => "已连接",
        "not connected. Resumes on your next message" => "未连接。下次发送消息时会恢复",
        "not connected" => "未连接",
        "Cancelled" => "已取消",
        "Cannot open a terminal: {}" => "无法打开终端：{}",
        "Put the working tree back to “{}”." => "把工作区恢复到“{}”。",
        "Ran {} commands" => "运行了 {} 条命令",
        "ran {} commands" => "运行了 {} 条命令",
        "Ran a command" => "运行了 1 条命令",
        "ran a command" => "运行了 1 条命令",
        "Edited {}" => "编辑了 {}",
        "Edited {} files" => "编辑了 {} 个文件",
        "Undo" => "撤销",
        "Took {}" => "用时 {}",
        "Edited {} file" => "已编辑 {} 个文件",
        "View changes" => "查看变更",
        "Show {} more files" => "再显示 {} 个文件",
        "Show fewer" => "收起",
        "Undone" => "已撤销",
        "the start of this turn" => "本轮开始前",
        ", {} failed" => "，{} 条失败",
        "Answered: {}" => "已回答：{}",
        "{} file changed" => "{} 个文件有更改",
        "{} unmodified lines" => "{} 行未修改",
        "All changes" => "全部更改",
        "No changes in this file." => "这个文件没有更改。",
        "{} files changed" => "{} 个文件有更改",
        ", agent {}" => "，智能体 {}",
        "Connected: {}" => "已连接：{}",
        "Failed: {}" => "失败：{}",
        "in {}" => "在 {}",
        "no project" => "无项目",
        "Working…" => "工作中…",
        "{} queued" => "{} 条排队中",
        "Next step: {}" => "下一步建议：{}",
        "Response ready. Click to view." => "本轮对话已完成，点击查看回复。",
        "A question needs your reply." => "有问题等你回答，点击查看。",
        "A permission request needs your approval." => "有权限请求待处理，点击查看。",
        "Response ready. Next step: {}" => "本轮对话已完成。下一步：{}",
        "Response ready" => "本轮对话已完成",
        "Enter to queue the next message" => "按 Enter 排队下一条消息",
        "Drop pictures to attach them" => "松开以添加图片",
        "this agent does not take images" => "这个智能体不支持图片",
        "Connection lost. Reconnecting… (try {} of {})" => "连接已断开，正在重连…（第 {} 次，共 {} 次）",
        "Add files or photos" => "添加文件或图片",
        "Add folder" => "添加文件夹",
        "Slash commands" => "斜杠命令",
        "Compact context" => "压缩上下文",
        "Context compacted. The next message continues from a summary." => "上下文已压缩，下一条消息将从摘要继续。",
        "only pictures, Word, Excel and text files, or things inside the project folder can be added" => "只能添加图片、Word、Excel、文本文件，或项目文件夹里的文件和文件夹",
        "Computer" => "电脑",
        "Spreadsheets" => "电子表格",
        "Create and edit spreadsheets" => "创建和编辑 Excel 表格",
        "Create and edit documents" => "创建和编辑文档",
        "Read, create and verify PDFs" => "读取、创建和验证 PDF",
        "Control the in-app browser" => "控制内置浏览器",
        "Control Mac apps" => "控制 Mac 应用",
        "Plugins" => "插件",
        "This computer" => "这台电脑",
        "Other agents" => "其他智能体",
        "Files and commands on this computer" => "读写这台电脑上的文件、运行命令",
        "Work with the other agents on this proxy" => "与这个代理上的其他智能体协作",
        "Copy" => "复制",
        "Copy message" => "复制消息",
        "Attach message as context" => "把消息作为上下文附加",
        "Rewind to here" => "回退到这里",
        "Takes this and what follows out of the conversation" => "把这条及之后的内容从对话中移除",
        "Not available while the agent is working." => "智能体工作中，暂不可用。",
        "Edit message" => "编辑消息",
        "Saving sends this as your latest message and restarts from here." => "保存后会作为你的最新消息发送，并从这里重新开始。",
        "Fork from here" => "从这里分叉",
        "Starts a new thread, keeps this one" => "开一个新线程，保留当前线程",
        "Copy message as Markdown" => "复制消息为 Markdown",
        "Mark as requiring usage credits" => "标记为需要用量额度",
        "Remove the usage credits mark" => "取消用量额度标记",
        "Context window" => "上下文窗口",
        "Update" => "更新",
        "Check for updates" => "检查更新",
        "Checking for updates…" => "正在检查更新…",
        "Up to date" => "已是最新版本",
        "Check failed. Click the version to retry." => "检查失败，请点击版本号重试。",
        "Usage" => "额度",
        "Tokens spent and the models that draw on paid usage credits." => "已消耗的 Token，以及会消耗付费额度的模型。",
        "Tokens used in this conversation" => "本次对话消耗的 Token",
        "Used today" => "今日累计用量",
        "Counted by this app across all threads, on this computer." => "由本应用统计，含这台电脑上的所有对话。",
        "Last 7 days" => "近 7 天",
        "Account quota left" => "账户剩余额度",
        "Current session" => "当前会话",
        "This week" => "本周",
        "Resets at {}" => "{} 重置",
        "Resets {} {}" => "{} {} 重置",
        "Now: {} of {}" => "已过 {}，共 {}",
        "Now: day {} of {}" => "现在：第 {} 天，共 {} 天",
        "{} hr" => "{} 小时",
        "{} min" => "{} 分钟",
        "Sunday" => "周日",
        "Monday" => "周一",
        "Tuesday" => "周二",
        "Wednesday" => "周三",
        "Thursday" => "周四",
        "Friday" => "周五",
        "Saturday" => "周六",
        "Shown once an agent that reports it (Claude Code) has answered." => "报告额度的智能体（Claude Code）回复过一次后显示。",
        "Used in this conversation" => "本次对话已用",
        "Context window: {}% used" => "上下文窗口已用 {}%",
        "Chat" => "对话",
        "Code" => "代码",
        "Explorer" => "资源管理器",
        "Refresh" => "刷新",
        "Add a project to browse its files." => "添加一个项目，浏览它的文件。",
        "Open a file from the explorer" => "从资源管理器打开文件",
        "Cmd+S saves" => "Cmd+S 保存",
        "keyword" => "关键字",
        "word" => "单词",
        "Save changes to {} before closing?" => "关闭前保存对 {} 的修改吗？",
        "Discard" => "放弃",
        "Could not save {}: {}" => "无法保存 {}：{}",
        "Ln {}, Col {}" => "第 {} 行，第 {} 列",
        "Inline edit" => "行内编辑",
        "Live preview" => "实时预览",
        "Markdown source" => "Markdown 源码",
        "Find" => "查找",
        "Replace" => "替换",
        "Replace all" => "全部替换",
        "No results" => "无结果",
        "Match case" => "区分大小写",
        "Previous match" => "上一个",
        "Next match" => "下一个",
        "{} cursors" => "{} 个光标",
        "New file" => "新建文件",
        "New folder" => "新建文件夹",
        "Rename" => "重命名",
        "The merge has conflicts. Resolve them, commit, then sync again." => "合并有冲突。请解决冲突并提交，然后再次同步。",
        "Rebase in progress" => "正在变基",
        "Continue" => "继续",
        "Skip" => "跳过",
        "Abort rebase" => "中止变基",
        "Abort the rebase and go back to before it?" => "中止变基并回到变基之前？",
        "Delete branch" => "删除分支",
        "Delete the branch {}?" => "删除分支 {}？",
        "{} is not fully merged. Delete it anyway? Its commits may be lost." => "{} 还没有完全合并。仍要删除吗？它的提交可能会丢失。",
        "This folder was not found." => "找不到这个文件夹。",
        "Switch branch" => "切换分支",
        "Create new branch…" => "创建新分支…",
        "Branch name" => "分支名称",
        "Create" => "创建",
        "Merge branch into current" => "合并分支到当前分支",
        "Merge in progress" => "正在合并",
        "Merge ready to commit" => "合并已就绪，可提交",
        "Abort merge" => "中止合并",
        "Abort the merge and go back to before it?" => "中止合并并回到合并之前？",
        "Resolve the merge conflicts first." => "请先解决合并冲突。",
        "Merge conflicts" => "合并冲突",
        "Accept current change (ours)" => "采用当前更改",
        "Accept incoming change (theirs)" => "采用传入更改",
        "Mark as resolved" => "标记为已解决",
        "Stash changes" => "储藏更改",
        "Put the changes aside, the message names the stash" => "把更改暂存起来，消息框里的文字作为储藏名称",
        "Stashes" => "储藏",
        "Drop stash" => "删除储藏",
        "Drop" => "删除",
        "Drop {}? This cannot be undone." => "删除 {}？此操作无法撤销。",
        "Pop stash: apply it and remove it" => "弹出储藏：应用并移除",
        "Apply stash and keep it" => "应用储藏并保留",
        "Repositories" => "存储库",
        "Source control" => "源代码管理",
        "There is no Git repository in this folder. Initialize one to track changes with Git." => "当前文件夹中没有 Git 仓库。可初始化一个仓库，用 Git 跟踪更改。",
        "Initialize repository" => "初始化仓库",
        "Publish to GitHub" => "发布到 GitHub",
        "Or publish this folder to a GitHub repository. It needs the GitHub CLI (gh), signed in." => "也可以把此文件夹发布到 GitHub 仓库。需要已登录的 GitHub CLI (gh)。",
        "Git is not installed on this computer." => "这台电脑上没有安装 Git。",
        "Add a project to use source control." => "添加项目后才能使用源代码管理。",
        "Message (Cmd+Enter to commit)" => "消息（Cmd+Enter 提交）",
        "Commit" => "提交",
        "Staged changes" => "暂存的更改",
        "History" => "提交记录",
        "Stage" => "暂存",
        "Unstage" => "取消暂存",
        "Stage all" => "全部暂存",
        "Unstage all" => "全部取消暂存",
        "Discard changes" => "放弃更改",
        "Open file" => "打开文件",
        "Sync" => "同步",
        "Syncing…" => "同步中…",
        "Publishing…" => "发布中…",
        "Repository name" => "仓库名称",
        "Private" => "私有",
        "Public" => "公开",
        "Publish" => "发布",
        "Discard changes to {}? This cannot be undone." => "放弃对 {} 的更改？此操作无法撤销。",
        "Select a change to see what differs." => "选择一项更改以查看差异。",
        "No differences." => "没有差异。",
        "GitHub CLI (gh) is not installed. Install it from cli.github.com, then run gh auth login." => "没有安装 GitHub CLI (gh)。请从 cli.github.com 安装，然后运行 gh auth login。",
        "Open" => "打开",
        "Fetching from the agent\u{2026}" => "正在从 agent 取回文件…",
        "Open with default app" => "用默认应用打开",
        "Reveal in Finder" => "在 Finder 中显示",
        "Reveal in file manager" => "在文件管理器中显示",
        "Add file to chat" => "将文件添加到聊天",
        "Cut" => "剪切",
        "Paste" => "粘贴",
        "Select all" => "全选",
        "Remove file" => "移除文件",
        "Insert selection into chat" => "将选中内容插入对话",
        "Clear" => "清屏",
        "Copy path" => "复制路径",
        "Copy relative path" => "复制相对路径",
        "Cannot paste a folder into itself" => "不能把文件夹粘贴到它自己里面",
        "Delete" => "删除",
        "Name" => "名称",
        "OK" => "确定",
        "Enter a name" => "请输入名称",
        "A name cannot contain slashes" => "名称不能包含斜杠",
        "{} already exists" => "{} 已存在",
        "Delete {}? This cannot be undone." => "删除 {}？此操作无法撤销。",
        "Delete {} and everything in it? This cannot be undone." => "删除 {} 及其中的所有内容？此操作无法撤销。",
        "No problems" => "没有问题",
        "{} problems" => "{} 个问题",
        "Unterminated comment" => "注释没有结束",
        "Unterminated string" => "字符串没有结束",
        "{} does not match {} on line {}" => "{} 与 {}（第 {} 行）不匹配",
        "Unexpected {}" => "多余的 {}",
        "Unclosed {}" => "{} 没有闭合",
        "Expected ':'" => "缺少冒号 ':'",
        "Remove image" => "移除图片",
        "Could not use the pasted image: {}" => "无法使用粘贴的图片：{}",
        "Actions" => "操作",
        "More models" => "更多模型",
        "Effort" => "推理强度",
        "Usage credits" => "用量额度",
        "Project and connection for new threads" => "新线程的项目和连接",
        "Project for new threads" => "新线程所在的项目",
        "Add project…" => "添加项目…",
        "Choose a project folder" => "选择项目文件夹",
        "Search" => "搜索",
        "Search folders…" => "搜索文件夹…",
        "Recent" => "最近使用",
        "No matching folder" => "没有匹配的文件夹",
        "Theme" => "主题",
        "Light, dark, or follow the system." => "浅色、深色，或跟随系统。",
        "Display language" => "显示语言",
        "Used for menus and messages in V9 Code." => "用于 V9 Code 的菜单和消息。",
        "Choose folders…" => "选择文件夹…",
        "Create project" => "创建项目",
        "Project name" => "项目名称",
        "Source folders" => "源文件夹",
        "Add folders on this computer" => "在此电脑上添加文件夹",
        "Choose project folders" => "选择项目文件夹",
        "Folder" => "文件夹",
        "That folder does not exist on this computer." => "这台电脑上没有这个文件夹。",
        "Pick a folder on this computer. The agent works on it through this app, wherever the agent runs." => "选择这台电脑上的文件夹。无论智能体运行在哪里，都通过本应用对它工作。",
        "Pick a project folder first: changes and checkpoints work on a folder on this computer." => "请先选一个项目文件夹：改动和检查点作用于这台电脑上的文件夹。",
        "The folder's name" => "文件夹名称",
        "The address needs a port after the colon, like {}" => "冒号后面需要写端口，例如 {}",
        "Show token" => "显示令牌",
        "Hide token" => "隐藏令牌",
        "Tick the models that draw on paid usage credits. They get a \"Requires usage credits\" tag in the model menu." => "勾选会消耗付费用量额度的模型，它们在模型菜单里会带“需要用量额度”标签。",
        "Models appear here once a connection has offered them." => "连接提供模型后会显示在这里。",
        "Model id or name" => "模型 ID 或名称",
        "Add" => "添加",
        "Requires usage credits" => "需要用量额度",
        "Mode" => "权限模式",
        "Model" => "模型",
        "Open a panel" => "打开面板",
        "Hide the side panel" => "隐藏侧边面板",
        "Show the session" => "显示会话",
        "Fill the window" => "铺满窗口",
        "Side panel: changes and terminal" => "侧边面板：更改和终端",
        "no project selected (the line under New thread picks one)" => "未选择项目（新建线程下面那一行可以选择）",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locale_tags() {
        for tag in ["zh", "zh-CN", "zh-Hans-CN", "zh_TW", "ZH-hk", "zh_CN.UTF-8"] {
            assert_eq!(from_locale(tag), Lang::Zh, "{tag}");
        }
        for tag in ["en", "en-US", "fr-FR", "de_DE.UTF-8", "ja-JP", "", "zhx", "C"] {
            assert_eq!(from_locale(tag), Lang::En, "{tag}");
        }
    }

    #[test]
    fn preference_beats_system() {
        assert_eq!(resolve("en", Some("zh-CN")), Lang::En);
        assert_eq!(resolve("zh", Some("en-US")), Lang::Zh);
        assert_eq!(resolve("", Some("zh-CN")), Lang::Zh);
        assert_eq!(resolve("", Some("fr-FR")), Lang::En);
        assert_eq!(resolve("", None), Lang::En);
        assert_eq!(resolve("klingon", Some("zh-CN")), Lang::Zh, "an unknown preference counts as automatic");
    }

    // one test body: the language is process-wide
    #[test]
    fn lookup_and_templates() {
        set(Lang::Zh);
        assert_eq!(tr("Settings"), "设置");
        assert_eq!(tr("not in the table"), "not in the table");
        assert_eq!(trf("Cannot open a terminal: {}", &["boom"]), "无法打开终端：boom");
        assert_eq!(trf("{} of {}", &["a", "b"]), "a of b");
        set(Lang::En);
        assert_eq!(tr("Settings"), "Settings");
        assert_eq!(trf("Cannot open a terminal: {}", &["boom"]), "Cannot open a terminal: boom");
    }
}
