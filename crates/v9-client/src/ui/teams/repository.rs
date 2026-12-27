use crate::theme::Tip;
use super::Board;
use super::{Project, egui, mpsc};
use serde_json::Value;
use std::process::Command;
use std::time::{Duration, Instant};
mod actions;
mod gitlab;
mod settings;
pub(super) use settings::Settings;
mod pulls;
use pulls::Pull;

#[derive(Default)]
pub(super) struct Lookup {
    path: Option<String>,
    #[allow(clippy::type_complexity)]
    pending: Option<mpsc::Receiver<(String, Result<Vec<Pull>, String>)>>,
    rows: Vec<Pull>,
    error: Option<String>,
    page: usize,
    updated: Option<Instant>,
    label: String,
    actions: actions::Actions,
}

impl Lookup {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        projects: &[Project],
        name: &str,
        pid: u64,
        board: &Board,
        busy: bool,
        cmd: &mut Option<Value>,
        query: &str,
        config: Option<&gitlab::Instance>,
    ) {
        let mut matches = projects.iter().filter(|p| p.name == name);
        let Some(project) = matches.next() else {
            ui.weak("未找到同名本地项目");
            return;
        };
        if matches.next().is_some() || !project.extra.is_empty() {
            ui.weak("存在同名项目或多个目录，无法唯一确定 Git 仓库");
            return;
        }
        let path = &project.path;
        if self.path.as_ref() != Some(path) {
            *self = Self {
                path: Some(path.clone()),
                ..Default::default()
            };
        }
        if let Some(rx) = &self.pending {
            match rx.try_recv() {
                Ok((label, result)) => {
                    self.label = label;
                    self.pending = None;
                    self.updated = Some(Instant::now());
                    match result {
                        Ok(rows) => {
                            self.rows = rows;
                            self.error = None;
                        }
                        Err(e) => {
                            self.rows.clear();
                            self.error = Some(e);
                        }
                    }
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.pending = None;
                    self.updated = Some(Instant::now());
                    self.error = Some("同步中断，请重试".into());
                }
                _ => {}
            }
        }
        if self.actions.poll(ui) {
            self.updated = None;
        }
        let refresh = ui
            .horizontal_wrapped(|ui| {
                ui.strong("远程 PR");
                ui.weak(&self.label);
                if self.pending.is_some() {
                    ui.spinner();
                    ui.label("同步中…");
                    false
                } else {
                    ui.button("刷新远程 PR").clicked()
                }
            })
            .inner;
        if let Some(t) = self.updated.filter(|_| self.pending.is_none()) {
            ui.ctx()
                .request_repaint_after(Duration::from_secs(300).saturating_sub(t.elapsed()));
        }
        if self.pending.is_none()
            && (refresh
                || self
                    .updated
                    .is_none_or(|t| t.elapsed() >= Duration::from_secs(300)))
        {
            let (tx, rx) = mpsc::channel();
            self.pending = Some(rx);
            let ctx = ui.ctx().clone();
            let dir = path.clone();
            let config = config.cloned();
            std::thread::spawn(move || {
                let result = match detect(&dir, config.as_ref()) {
                    Ok(repo) => {
                        let rows = pulls::fetch(&repo, config.as_ref());
                        (repo, rows)
                    }
                    Err(e) => (String::new(), Err(e)),
                };
                let _ = tx.send(result);
                ctx.request_repaint();
            });
        }
        let writable = self
            .label
            .split_once(" · ")
            .filter(|(platform, _)| {
                (matches!(*platform, "GitHub" | "Gitee")
                    || gitlab::Instance::resolve(platform, config).is_some())
                    && self.error.is_none()
            })
            .map(|_| self.label.as_str());
        if let Some(repo) = writable {
            self.actions
                .show(ui, repo, path, self.pending.is_some(), config);
        }
        if let Some(e) = &self.error {
            ui.weak(e);
        } else if self.updated.is_some() {
            let q = query.trim().to_lowercase();
            let rows: Vec<_> = self
                .rows
                .iter()
                .filter(|r| {
                    format!(
                        "#{} {} {} {} {}",
                        r.id, r.title, r.author, r.source, r.target
                    )
                    .to_lowercase()
                    .contains(&q)
                })
                .collect();
            self.page = self.page.min(rows.len().saturating_sub(1) / 5);
            ui.horizontal_wrapped(|ui| {
                let limit = if self.label.starts_with("Bitbucket · ") {
                    50
                } else {
                    100
                };
                ui.weak(format!("匹配 {} 条 · 最多读取最近 {limit} 条", rows.len()));
                if self.page > 0 && ui.button("上一页").clicked() {
                    self.page -= 1;
                }
                if (self.page + 1) * 5 < rows.len() && ui.button("下一页").clicked() {
                    self.page += 1;
                }
            });
            for r in rows.into_iter().skip(self.page * 5).take(5) {
                ui.separator();
                ui.horizontal_wrapped(|ui| {
                    ui.strong(&r.state);
                    ui.hyperlink_to(format!("#{} {}", r.id, r.title), &r.url);
                    if let Some(repo) = writable {
                        self.actions
                            .merge_button(ui, repo, r, self.pending.is_some());
                    }
                    if !r.review.is_empty() {
                        ui.label(&r.review);
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    ui.weak(format!("{} · {} → {}", r.author, r.source, r.target));
                    if let Some(p) = board.posts.iter().find(|p| {
                        p.0 == pid && p.2 == "PR" && p.4.lines().next() == Some(r.url.as_str())
                    }) {
                        ui.label(format!("已导入团队 #{}", p.1));
                    } else if r.source.is_empty() || r.target.is_empty() {
                        ui.weak("分支信息不完整，无法导入");
                    } else if ui
                        .add_enabled(
                            !busy && self.pending.is_none(),
                            egui::Button::new("导入团队"),
                        )
                        .tip(
                            "将标题、分支和链接发布给团队并通知成员，之后可在 Issue 中关联",
                        )
                        .clicked()
                    {
                        *cmd = Some(r.publish(pid));
                    }
                });
            }
        }
        ui.separator();
        ui.strong("团队 PR");
    }
}

fn detect(dir: &str, config: Option<&gitlab::Instance>) -> Result<String, String> {
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .current_dir(dir)
            .args(args)
            .output()
            .ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
    };
    let Some(names) = git(&["remote"]) else {
        return Err("无法读取本地 Git 仓库".into());
    };
    let remote = if names.lines().any(|r| r == "origin") {
        "origin"
    } else if names.is_empty() {
        return Err("本地仓库未配置 Git 远程地址".into());
    } else if names.lines().count() == 1 {
        names.as_str()
    } else {
        return Err("存在多个 Git 远程地址，未指定 origin".into());
    };
    git(&["remote", "get-url", "--", remote])
        .and_then(|url| describe(&url, config))
        .ok_or_else(|| "无法识别 Git 远程地址".into())
}

// Display only host and repository, never credentials, query strings or fragments.
fn describe(url: &str, config: Option<&gitlab::Instance>) -> Option<String> {
    if let Some(label) = config.and_then(|instance| instance.describe(url)) {
        return Some(label);
    }
    let url = url.split(['?', '#']).next()?;
    let (host, path) = if let Some((scheme, rest)) = url.split_once("://") {
        if !matches!(scheme, "https" | "http" | "ssh" | "git") {
            return None;
        }
        let (authority, path) = rest.split_once('/')?;
        (authority.rsplit('@').next()?.split(':').next()?, path)
    } else {
        let (authority, path) = url.split_once(':')?;
        (authority.rsplit('@').next()?, path)
    };
    if host.len() < 2
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-_".contains(&b))
    {
        return None;
    }
    let host = host.to_ascii_lowercase();
    let path = path.trim_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    if path.is_empty() || path.contains(['@', '\\']) || path.chars().any(char::is_control) {
        return None;
    }
    let platform = match host.as_str() {
        "github.com" | "ssh.github.com" => "GitHub",
        "gitlab.com" | "altssh.gitlab.com" => "GitLab",
        "gitee.com" => "Gitee",
        "bitbucket.org" => "Bitbucket",
        _ => &host,
    };
    Some(format!("{platform} · {path}"))
}

#[test]
fn remote_formats() {
    for (url, label) in [
        ("git@github.com:org/app.git", "GitHub · org/app"),
        (
            "https://user:key@gitee.com/org/app.git?token=x",
            "Gitee · org/app",
        ),
        ("ssh://git@gitlab.com:2222/a/b/app.git", "GitLab · a/b/app"),
        (
            "git@code.example.com:org/app.git",
            "code.example.com · org/app",
        ),
    ] {
        assert_eq!(describe(url, None).as_deref(), Some(label));
    }
    assert_eq!(describe("file:///local/app.git", None), None);
    assert_eq!(describe("/local/app.git", None), None);
}
