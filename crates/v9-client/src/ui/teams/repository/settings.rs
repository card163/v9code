use super::{egui, gitlab::Instance, mpsc};
use std::{
    io::Write,
    path::{Path, PathBuf},
    time::Duration,
};

#[derive(Default)]
pub(in crate::ui::teams) struct Settings {
    pub active: Option<Instance>,
    address: String,
    replacement: String,
    status: String,
    pending: Option<mpsc::Receiver<String>>,
    confirming: bool,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Saved {
    address: String,
    token: String,
}

fn file(state: &Path) -> PathBuf {
    state.with_extension("gitlab.json")
}

impl Settings {
    pub fn load(state: &Path) -> Self {
        let mut status = String::new();
        let active = match std::fs::read(file(state)) {
            Ok(bytes) => serde_json::from_slice::<Saved>(&bytes)
                .ok()
                .and_then(|saved| {
                    let mut gl = Instance::custom(&saved.address)?;
                    gl.secret = saved.token;
                    Some(gl)
                })
                .or_else(|| {
                    status = "无法读取已保存的配置，请重新设置".into();
                    None
                }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Instance::configured(),
            Err(_) => {
                status = "无法读取本地配置文件".into();
                None
            }
        };
        let address = active
            .as_ref()
            .map(|gl| gl.base.clone())
            .unwrap_or_default();
        Self {
            active,
            address,
            status,
            ..Default::default()
        }
    }
    fn candidate(&self) -> Result<Instance, &'static str> {
        let mut gl = Instance::custom(&self.address)
            .ok_or("请填写 HTTPS 实例根地址，不含账号、令牌或查询参数")?;
        if gl.base.ends_with("/api/v4") {
            return Err("请去掉地址末尾的 /api/v4");
        }
        gl.secret = if self.replacement.trim().is_empty() {
            self.active
                .as_ref()
                .filter(|old| old.base == gl.base)
                .map(|old| old.secret.clone())
                .unwrap_or_default()
        } else {
            self.replacement.trim().into()
        };
        if gl.secret.trim().is_empty() || gl.secret.chars().any(char::is_whitespace) {
            return Err("请输入访问令牌。更换实例地址时需要重新输入令牌。");
        }
        Ok(gl)
    }
    fn save(&mut self, state: &Path) -> Result<(), &'static str> {
        let gl = self.candidate()?;
        let dest = file(state);
        let dir = dest.parent().unwrap_or(Path::new("."));
        let write = || -> std::io::Result<()> {
            std::fs::create_dir_all(dir)?;
            let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                tmp.as_file()
                    .set_permissions(std::fs::Permissions::from_mode(0o600))?;
            }
            serde_json::to_writer(
                &mut tmp,
                &Saved {
                    address: gl.base.clone(),
                    token: gl.secret.clone(),
                },
            )?;
            tmp.flush()?;
            tmp.persist(&dest)?;
            Ok(())
        };
        write().map_err(|_| "保存失败，请检查本地目录权限")?;
        self.address = gl.base.clone();
        self.active = Some(gl);
        self.replacement.clear();
        Ok(())
    }
    pub fn show(&mut self, ui: &mut egui::Ui, state: &Path) -> bool {
        ui.spacing_mut().item_spacing.y = 10.;
        ui.weak("匹配项目的 Git 远程地址后，可在「查看 PR」中同步、创建和合并 MR。");
        ui.separator();
        if let Some(rx) = &self.pending {
            match rx.try_recv() {
                Ok(msg) => {
                    self.status = msg;
                    self.pending = None;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.status = "连接测试中断".into();
                    self.pending = None;
                }
                _ => {}
            }
        }
        let mut changed = false;
        ui.add_enabled_ui(self.pending.is_none(), |ui| {
            ui.strong("实例地址");
            let edited = ui
                .add(
                    egui::TextEdit::singleline(&mut self.address)
                        .desired_width(f32::INFINITY)
                        .hint_text("https://gitlab.example.com"),
                )
                .changed();
            if edited {
                self.replacement.clear();
            }
            ui.strong("个人访问令牌");
            let keep = self.active.as_ref().is_some_and(|gl| {
                !gl.secret.is_empty() && self.address.trim().trim_end_matches('/') == gl.base
            });
            let token_edited = ui
                .add(
                    egui::TextEdit::singleline(&mut self.replacement)
                        .password(true)
                        .desired_width(f32::INFINITY)
                        .hint_text(if keep {
                            "已配置，留空保持不变"
                        } else {
                            "输入具有 api 权限的令牌"
                        }),
                )
                .changed();
            if edited || token_edited {
                self.status.clear();
                self.confirming = false;
            }
            ui.weak("令牌仅保存在本机的独立配置文件中，未加密。测试连接会向上方实例验证身份。");
            ui.horizontal_wrapped(|ui| {
                if ui.button("保存").clicked() {
                    self.confirming = false;
                    match self.save(state) {
                        Ok(()) => {
                            self.status = "已保存，立即生效".into();
                            changed = true;
                        }
                        Err(msg) => self.status = msg.into(),
                    }
                }
                if ui.button("测试连接").clicked() {
                    match self.candidate() {
                        Err(msg) => self.status = msg.into(),
                        Ok(gl) => {
                            let (tx, rx) = mpsc::channel();
                            self.pending = Some(rx);
                            self.status = "正在测试连接…".into();
                            let ctx = ui.ctx().clone();
                            std::thread::spawn(move || {
                                let _ = tx.send(probe(gl).into());
                                ctx.request_repaint();
                            });
                        }
                    }
                }
                if ui.button("清除本地配置").clicked() {
                    self.confirming = true;
                }
            });
            if self.confirming {
                ui.horizontal_wrapped(|ui| {
                    ui.label("清除后将回退到已有的环境变量配置。");
                    if ui.button("确认清除").clicked() {
                        match std::fs::remove_file(file(state)) {
                            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                                self.status = "清除失败，请检查文件权限".into()
                            }
                            _ => {
                                *self = Self::load(state);
                                self.status = "已清除本地配置".into();
                                changed = true;
                            }
                        }
                    }
                    if ui.button("取消").clicked() {
                        self.confirming = false;
                    }
                });
            }
        });
        if !self.status.is_empty() {
            ui.label(&self.status);
        }
        changed
    }
}

fn probe(gl: Instance) -> &'static str {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(12)))
        .max_redirects(0)
        .http_status_as_error(false)
        .build()
        .into();
    let Ok(mut response) = agent
        .get(format!("{}/api/v4/user", gl.base))
        .header("Authorization", format!("Bearer {}", gl.secret))
        .call()
    else {
        return "连接失败，请检查地址、网络和证书";
    };
    match response.status().as_u16() {
        200 => {
            let user = response
                .body_mut()
                .read_to_string()
                .ok()
                .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok());
            if user.is_some_and(|v| v["id"].is_u64() && v["username"].is_string()) {
                "身份验证成功。项目写入权限由 GitLab 单独检查。"
            } else {
                "响应异常，请检查实例根地址"
            }
        }
        401 | 403 => "令牌无效或权限不足",
        _ => "请检查 GitLab 地址及 API 访问权限",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn save_reload_and_change_host() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        let mut settings = Settings {
            address: "https://code.example.org:8443/gitlab/".into(),
            replacement: "test-token".into(),
            ..Default::default()
        };
        settings.save(&path).unwrap();
        assert!(settings.replacement.is_empty());
        assert!(!path.exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                file(&path).metadata().unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        let mut loaded = Settings::load(&path);
        assert_eq!(loaded.candidate().unwrap().secret, "test-token");
        loaded.address = "https://other.example.org".into();
        assert!(loaded.save(&path).is_err());
        loaded.replacement = "new-token".into();
        loaded.save(&path).unwrap();
        assert_eq!(
            Settings::load(&path).candidate().unwrap().secret,
            "new-token"
        );
    }
}
