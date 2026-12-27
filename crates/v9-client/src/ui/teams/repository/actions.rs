use super::gitlab;
use super::{Pull, detect, egui, mpsc, pulls};
use serde_json::{Value, json};
use std::{io::Write, process::Stdio};

#[derive(Default, Clone)]
struct Draft {
    source: String,
    target: String,
    title: String,
    body: String,
}
#[derive(Clone)]
enum Action {
    Create(Draft),
    Merge {
        id: u64,
        title: String,
        source: String,
        target: String,
        sha: String,
        method: &'static str,
    },
}
#[derive(Default)]
pub(super) struct Actions {
    form: Option<(String, Action)>,
    pending: Option<mpsc::Receiver<Result<String, String>>>,
    message: String,
}

impl Actions {
    pub fn poll(&mut self, ui: &mut egui::Ui) -> bool {
        if let Some(rx) = &self.pending {
            let result = match rx.try_recv() {
                Ok(r) => r,
                Err(mpsc::TryRecvError::Empty) => {
                    ui.spinner();
                    ui.label("正在提交至远程仓库…");
                    return false;
                }
                Err(_) => Err("提交结果未知，请刷新核实".into()),
            };
            self.pending = None;
            self.message = match result {
                Ok(msg) => {
                    self.form = None;
                    msg
                }
                Err(e) => e,
            };
            ui.ctx().request_repaint();
            return true;
        }
        if !self.message.is_empty() {
            ui.label(&self.message);
        }
        false
    }
    pub fn merge_button(&mut self, ui: &mut egui::Ui, repo: &str, r: &Pull, loading: bool) {
        if r.state == "进行中"
            && !r.sha.is_empty()
            && ui
                .add_enabled(
                    !loading && self.pending.is_none() && self.form.is_none(),
                    egui::Button::new("合并远程 PR…"),
                )
                .clicked()
        {
            self.message.clear();
            self.form = Some((
                repo.into(),
                Action::Merge {
                    id: r.id,
                    title: r.title.clone(),
                    source: r.source.clone(),
                    target: r.target.clone(),
                    sha: r.sha.clone(),
                    method: "merge",
                },
            ));
        }
    }
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        repo: &str,
        path: &str,
        loading: bool,
        config: Option<&gitlab::Instance>,
    ) {
        if self.pending.is_some() {
            return;
        }
        if self.form.as_ref().is_some_and(|(old, _)| old != repo) {
            self.form = None;
        }
        if self.form.is_none()
            && ui
                .add_enabled(!loading, egui::Button::new("发起远程 PR"))
                .clicked()
        {
            self.message.clear();
            self.form = Some((repo.into(), Action::Create(Draft::default())));
        }
        let Some((_, action)) = &mut self.form else {
            return;
        };
        let mut submit = false;
        let mut cancel = false;
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.strong(repo);
            let instance = repo
                .split_once(" · ")
                .and_then(|(provider, _)| gitlab::Instance::resolve(provider, config));
            let gitlab = instance.is_some();
            let gitee = repo.starts_with("Gitee · ");
            let authorized = if let Some(gl) = instance.as_ref() {
                !gl.secret.trim().is_empty()
            } else {
                !gitee || std::env::var("GITEE_TOKEN").is_ok_and(|v| !v.trim().is_empty())
            };
            if !authorized {
                ui.weak(
                    if instance
                        .as_ref()
                        .is_some_and(|gl| gl.token == gitlab::TOKEN)
                    {
                        gitlab::SETUP
                    } else if gitee {
                        "请配置 GITEE_TOKEN"
                    } else {
                        "请配置 GITLAB_TOKEN"
                    },
                );
            }
            let (caption, valid) = match action {
                Action::Create(d) => {
                    ui.weak("填写已推送的分支名。此操作不会推送本地提交。");
                    for (label, value) in [
                        ("源分支", &mut d.source),
                        ("目标分支", &mut d.target),
                        ("PR 标题", &mut d.title),
                    ] {
                        ui.add(
                            egui::TextEdit::singleline(value)
                                .hint_text(label)
                                .desired_width(f32::INFINITY),
                        );
                    }
                    ui.add(
                        egui::TextEdit::multiline(&mut d.body)
                            .hint_text("描述（可选）")
                            .desired_rows(3)
                            .desired_width(f32::INFINITY),
                    );
                    (
                        if gitlab {
                            "在 GitLab 创建 MR"
                        } else if gitee {
                            "在 Gitee 创建 PR"
                        } else {
                            "在 GitHub 创建 PR"
                        },
                        !d.title.trim().is_empty()
                            && !d.source.trim().is_empty()
                            && !d.target.trim().is_empty()
                            && d.source.trim() != d.target.trim(),
                    )
                }
                Action::Merge {
                    id,
                    title,
                    source,
                    target,
                    sha,
                    method,
                } => {
                    ui.strong(format!("合并 #{id} {title}"));
                    ui.label(format!(
                        "{source} → {target} · {}",
                        sha.chars().take(12).collect::<String>()
                    ));
                    ui.horizontal_wrapped(|ui| {
                        for m in ["merge", "squash", "rebase"] {
                            if gitlab && m == "rebase" {
                                continue;
                            }
                            ui.selectable_value(
                                method,
                                m,
                                if gitlab && m == "merge" {
                                    "按项目设置合并"
                                } else {
                                    m
                                },
                            );
                        }
                    });
                    ui.weak("确认后将更新目标分支。");
                    if gitee {
                        ui.weak("Gitee 仅支持合并前核对版本，核对后推送的新提交也可能被合并。");
                    }
                    ("确认合并到远程", true)
                }
            };
            ui.horizontal(|ui| {
                submit = ui
                    .add_enabled(valid && !loading && authorized, egui::Button::new(caption))
                    .clicked();
                cancel = ui.button("取消").clicked();
            });
        });
        if cancel {
            self.form = None;
            return;
        }
        if submit {
            let action = action.clone();
            let (repo, path) = (repo.to_owned(), path.to_owned());
            let (tx, rx) = mpsc::channel();
            self.pending = Some(rx);
            self.message.clear();
            let ctx = ui.ctx().clone();
            let config = config.cloned();
            std::thread::spawn(move || {
                let _ = tx.send(run(&repo, &path, action, config.as_ref()));
                ctx.request_repaint();
            });
        }
    }
}

fn run(
    label: &str,
    path: &str,
    action: Action,
    config: Option<&gitlab::Instance>,
) -> Result<String, String> {
    if detect(path, config)? != label {
        return Err("仓库地址已变化，请刷新后重试".into());
    }
    let (platform, repo) = label.split_once(" · ").ok_or("无法识别仓库")?;
    let kind = if gitlab::Instance::resolve(platform, config).is_some() {
        "GitLab"
    } else {
        platform
    };
    execute(kind, repo, action, |method, url, body| match kind {
        "GitHub" => api(method, url, body),
        "GitLab" | "Gitee" => remote_api(platform, method, url, body, config),
        _ => Err("暂不支持此平台".into()),
    })
}

fn execute(
    platform: &str,
    repo: &str,
    action: Action,
    mut call: impl FnMut(&str, &str, Option<Value>) -> Result<Value, String>,
) -> Result<String, String> {
    let gitlab = platform == "GitLab";
    let gitee = platform == "Gitee";
    let endpoint = match platform {
        "GitLab" => format!("projects/{}/merge_requests", repo.replace('/', "%2F")),
        "GitHub" | "Gitee" => format!("repos/{repo}/pulls"),
        _ => return Err("不支持的远程平台".into()),
    };
    let kind = if gitlab { "MR" } else { "PR" };
    match action {
        Action::Create(d) => {
            let payload = if gitlab {
                json!({"source_branch":d.source.trim(),"target_branch":d.target.trim(),"title":d.title.trim(),"description":d.body,"remove_source_branch":false})
            } else {
                json!({"head":d.source.trim(),"base":d.target.trim(),"title":d.title.trim(),"body":d.body})
            };
            let response = call("POST", &endpoint, Some(payload))?;
            let id = response[if gitlab { "iid" } else { "number" }]
                .as_u64()
                .ok_or("创建结果未知，请刷新核实")?;
            Ok(format!("已创建 {platform} {kind} #{id}"))
        }
        Action::Merge {
            id,
            target,
            sha,
            method,
            ..
        } => {
            let url = format!("{endpoint}/{id}");
            let current = call("GET", &url, None)?;
            let valid = if gitlab {
                current["state"] == "opened"
                    && current["draft"] != true
                    && current["work_in_progress"] != true
                    && current["sha"] == sha
                    && current["target_branch"] == target
            } else {
                current["state"] == "open"
                    && (current["draft"] == false || (gitee && current["draft"].is_null()))
                    && current["head"]["sha"] == sha
                    && current["base"]["ref"] == target
            };
            if !valid || sha.is_empty() {
                return Err("状态、提交或目标分支已变化，请取消并重新选择".into());
            }
            let payload = if gitlab {
                if !matches!(method, "merge" | "squash") {
                    return Err("GitLab 不支持该合并方式".into());
                }
                let mut data = json!({"sha":sha,"should_remove_source_branch":false});
                if method == "squash" {
                    data["squash"] = json!(true);
                }
                data
            } else if gitee {
                json!({"merge_method":method,"prune_source_branch":false})
            } else {
                json!({"sha":sha,"merge_method":method})
            };
            let result = call("PUT", &format!("{url}/merge"), Some(payload))?;
            let merged = if gitlab {
                result["state"] == "merged"
            } else if gitee {
                let latest = call("GET", &url, None)?;
                latest["merged"] == true
                    || latest["state"] == "merged"
                    || latest["merged_at"].is_string()
            } else {
                result["merged"] == true
            };
            if !merged {
                return Err(format!(
                    "{platform} 尚未确认合并，请刷新并检查审核、冲突和分支保护规则"
                ));
            }
            Ok(format!("已将 {platform} {kind} #{id} 合并到 {target}"))
        }
    }
}

fn remote_api(
    platform: &str,
    method: &str,
    url: &str,
    body: Option<Value>,
    config: Option<&gitlab::Instance>,
) -> Result<Value, String> {
    let (base, key, secret) = if let Some(gl) = gitlab::Instance::resolve(platform, config) {
        (format!("{}/api/v4", gl.base), gl.token, gl.secret)
    } else if platform == "Gitee" {
        (
            "https://gitee.com/api/v5".to_string(),
            "GITEE_TOKEN",
            std::env::var("GITEE_TOKEN").unwrap_or_default(),
        )
    } else {
        return Err("不支持的远程平台".into());
    };
    let token = Some(secret)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| format!("请配置 {key}"))?;
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(std::time::Duration::from_secs(25)))
        .max_redirects(0)
        .http_status_as_error(false)
        .build()
        .into();
    let req = ureq::http::Request::builder()
        .method(method)
        .uri(format!("{base}/{url}"))
        .header("Authorization", format!("Bearer {}", token.trim()))
        .header("Accept", "application/json")
        .header("Content-Type", "application/json")
        .header("User-Agent", "V9Code")
        .body(body.map(|v| v.to_string()).unwrap_or_default())
        .map_err(|_| "请求参数或令牌无效")?;
    let mut response = agent.run(req).map_err(|_| "网络异常，请刷新核实操作结果")?;
    match response.status().as_u16() {
        200..=299 => {}
        401 | 403 | 404 => return Err(format!("请检查 {key}、仓库权限和分支保护规则")),
        400 | 405 | 409 | 422 => {
            return Err("请检查分支、重复请求、提交版本、冲突和审核状态".into());
        }
        429 => return Err("请求过于频繁，请稍后重试".into()),
        n => return Err(format!("{platform} 请求失败（{n}），请刷新核实")),
    }
    if platform == "Gitee" && method == "PUT" {
        return Ok(Value::Null);
    }
    let text = response
        .body_mut()
        .with_config()
        .limit(4 * 1024 * 1024)
        .read_to_string()
        .map_err(|_| "无法读取响应，请刷新核实")?;
    serde_json::from_str(&text).map_err(|_| "响应格式异常，请刷新核实".into())
}

fn api(method: &str, url: &str, body: Option<Value>) -> Result<Value, String> {
    let mut cmd = pulls::gh();
    cmd.args(["api", "--hostname", "github.com", "--method", method, url])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if body.is_some() {
        cmd.args(["--input", "-"]).stdin(Stdio::piped());
    }
    let mut child = cmd
        .spawn()
        .map_err(|_| "请安装 GitHub CLI 并通过 gh auth login 登录")?;
    if let Some(data) = body {
        let write = child
            .stdin
            .take()
            .unwrap()
            .write_all(data.to_string().as_bytes());
        if write.is_err() {
            let _ = child.wait_with_output();
            return Err("提交失败，请刷新核实".into());
        }
    }
    let out = child
        .wait_with_output()
        .map_err(|_| "提交结果未知，请刷新核实")?;
    if !out.status.success() {
        let error = String::from_utf8_lossy(&out.stderr);
        return Err(if error.contains("422") {
            "请检查分支是否已推送、有提交差异或已存在相同 PR"
        } else if error.contains("405") || error.contains("409") {
            "无法合并，请检查最新提交、冲突、审核和分支保护规则"
        } else if error.contains("403") || error.contains("401") || error.contains("404") {
            "请检查 GitHub 登录状态和仓库写入权限"
        } else {
            "GitHub 请求失败，请刷新核实结果并检查 gh 登录状态"
        }
        .into());
    }
    serde_json::from_slice(&out.stdout).map_err(|_| "提交结果未知，请刷新核实".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn merge() -> Action {
        Action::Merge {
            id: 42,
            title: "fix".into(),
            source: "topic".into(),
            target: "main".into(),
            sha: "abc".into(),
            method: "squash",
        }
    }
    #[test]
    fn create_uses_explicit_repo_and_json() {
        let draft = Draft {
            source: "topic".into(),
            target: "main".into(),
            title: " 修复 ".into(),
            body: "a\nb".into(),
        };
        let msg = execute(
            "GitHub",
            "org/repo",
            Action::Create(draft),
            |method, url, body| {
                assert_eq!((method, url), ("POST", "repos/org/repo/pulls"));
                assert_eq!(
                    body.unwrap(),
                    json!({"head":"topic","base":"main","title":"修复","body":"a\nb"})
                );
                Ok(json!({"number":42}))
            },
        )
        .unwrap();
        assert!(msg.contains("#42"));
    }
    fn current() -> Value {
        json!({"state":"open","draft":false,"base":{"ref":"main"},"head":{"sha":"abc"}})
    }
    #[test]
    fn stale_or_ineligible_pull_never_writes() {
        for (key, value) in [
            ("/head/sha", json!("changed")),
            ("/base/ref", json!("release")),
            ("/state", json!("closed")),
            ("/draft", json!(true)),
        ] {
            let mut data = current();
            *data.pointer_mut(key).unwrap() = value;
            assert!(
                execute("GitHub", "org/repo", merge(), |method, _, _| {
                    assert_eq!(method, "GET");
                    Ok(data.clone())
                })
                .is_err()
            );
        }
    }
    #[test]
    fn merge_pins_sha_and_requires_confirmation_from_github() {
        for merged in [true, false] {
            let mut calls = 0;
            let result = execute("GitHub", "org/repo", merge(), |method, url, body| {
                calls += 1;
                if calls == 1 {
                    assert_eq!((method, url), ("GET", "repos/org/repo/pulls/42"));
                    return Ok(current());
                }
                assert_eq!((method, url), ("PUT", "repos/org/repo/pulls/42/merge"));
                assert_eq!(body.unwrap(), json!({"sha":"abc","merge_method":"squash"}));
                Ok(json!({"merged":merged}))
            });
            assert_eq!(calls, 2);
            assert_eq!(result.is_ok(), merged);
        }
    }

    #[test]
    fn gitlab_and_gitee_create() {
        for (provider, path, endpoint) in [
            (
                "GitLab",
                "group/sub/repo",
                "projects/group%2Fsub%2Frepo/merge_requests",
            ),
            ("Gitee", "org/repo", "repos/org/repo/pulls"),
        ] {
            let draft = Draft {
                source: "topic".into(),
                target: "main".into(),
                title: "fix".into(),
                body: "details".into(),
            };
            let result=execute(provider,path,Action::Create(draft),|method,url,data|{
                assert_eq!((method,url),("POST",endpoint));
                let body=data.unwrap();
                if provider=="GitLab"{
                    assert_eq!(body,json!({"source_branch":"topic","target_branch":"main","title":"fix","description":"details","remove_source_branch":false}));
                    Ok(json!({"id":900,"iid":42}))
                }else{
                    assert_eq!(body,json!({"head":"topic","base":"main","title":"fix","body":"details"}));
                    Ok(json!({"number":42}))
                }
            }).unwrap();
            assert!(result.contains("#42"));
        }
    }
    #[test]
    fn gitlab_and_gitee_check_before_and_after_merge() {
        for provider in ["GitLab", "Gitee"] {
            for scenario in ["ok", "stale", "draft", "retargeted", "unconfirmed"] {
                let gl = provider == "GitLab";
                let mut calls = 0;
                let result = execute(provider, "org/repo", merge(), |method, url, data| {
                    calls += 1;
                    let endpoint = if gl {
                        "projects/org%2Frepo/merge_requests/42"
                    } else {
                        "repos/org/repo/pulls/42"
                    };
                    let done = scenario == "ok";
                    match calls {
                        1 => {
                            assert_eq!((method, url), ("GET", endpoint));
                            let sha = if scenario == "stale" { "other" } else { "abc" };
                            let target = if scenario == "retargeted" {
                                "release"
                            } else {
                                "main"
                            };
                            let draft = scenario == "draft";
                            Ok(if gl {
                                json!({"state":"opened","sha":sha,"target_branch":target,"draft":draft})
                            } else {
                                json!({"state":"open","head":{"sha":sha},"base":{"ref":target},"draft":draft})
                            })
                        }
                        2 => {
                            assert_eq!(method, "PUT");
                            assert_eq!(url, format!("{endpoint}/merge"));
                            if gl {
                                assert_eq!(
                                    data.unwrap(),
                                    json!({"sha":"abc","squash":true,"should_remove_source_branch":false})
                                );
                                Ok(json!({"state":if done{"merged"}else{"opened"}}))
                            } else {
                                assert_eq!(
                                    data.unwrap(),
                                    json!({"merge_method":"squash","prune_source_branch":false})
                                );
                                Ok(Value::Null)
                            }
                        }
                        3 if !gl => {
                            assert_eq!((method, url), ("GET", endpoint));
                            Ok(json!({"merged":done}))
                        }
                        _ => panic!("unexpected API call"),
                    }
                });
                assert_eq!(scenario == "ok", result.is_ok());
                assert_eq!(
                    calls,
                    if matches!(scenario, "ok" | "unconfirmed") {
                        if gl { 2 } else { 3 }
                    } else {
                        1
                    }
                );
            }
        }
    }
}
