use url::Url;

pub const TOKEN: &str = "GITLAB_SELF_HOSTED_TOKEN";
pub const SETUP: &str = "请在「设置 → 自建 GitLab」中配置实例地址和访问令牌";

#[derive(Clone)]
pub struct Instance {
    pub secret: String,
    pub base: String,
    pub token: &'static str,
}

impl Instance {
    pub fn configured() -> Option<Self> {
        let mut gl = Self::custom(&std::env::var("GITLAB_SELF_HOSTED_URL").ok()?)?;
        gl.secret = std::env::var(TOKEN).unwrap_or_default();
        Some(gl)
    }
    pub fn custom(raw: &str) -> Option<Self> {
        let url = Url::parse(raw.trim()).ok()?;
        if url.scheme() != "https"
            || url.host_str().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
            || !url
                .path()
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"/._-".contains(&b))
        {
            return None;
        }
        Some(Self {
            base: url.as_str().trim_end_matches('/').into(),
            token: TOKEN,
            secret: String::new(),
        })
    }
    pub fn resolve(provider: &str, config: Option<&Self>) -> Option<Self> {
        if provider == "GitLab" {
            return Some(Self {
                base: "https://gitlab.com".into(),
                token: "GITLAB_TOKEN",
                secret: std::env::var("GITLAB_TOKEN").unwrap_or_default(),
            });
        }
        if !provider.starts_with("GitLab (") {
            return None;
        }
        config
            .cloned()
            .filter(|instance| instance.provider() == provider)
    }
    fn provider(&self) -> String {
        format!("GitLab ({})", self.base)
    }
    // Only a locally configured instance may receive its token. Never derive
    // an API destination from the remote's authority or the displayed label.
    pub fn describe(&self, remote: &str) -> Option<String> {
        let base = Url::parse(&self.base).ok()?;
        let remote = if remote.contains("://") {
            Url::parse(remote).ok()?
        } else {
            let (authority, path) = remote.split_once(':')?;
            Url::parse(&format!("ssh://{authority}/{path}")).ok()?
        };
        if !remote.host_str()?.eq_ignore_ascii_case(base.host_str()?) {
            return None;
        }
        let path = match remote.scheme() {
            "https" if remote.port() == base.port() => remote
                .path()
                .strip_prefix(base.path().trim_end_matches('/'))?
                .strip_prefix('/')?,
            "ssh" => remote.path().trim_start_matches('/'),
            _ => return None,
        };
        let path = path.trim_end_matches('/');
        let path = path.strip_suffix(".git").unwrap_or(path);
        if !path.contains('/')
            || !path.split('/').all(|s| {
                !matches!(s, "" | "." | "..")
                    && s.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
            })
        {
            return None;
        }
        Some(format!("{} · {path}", self.provider()))
    }
    pub fn list(&self, path: &str) -> String {
        format!(
            "{}/api/v4/projects/{}/merge_requests?scope=all&state=all&order_by=updated_at&per_page=100",
            self.base,
            path.replace('/', "%2F")
        )
    }
    pub fn link(&self, path: &str, id: u64) -> String {
        format!("{}/{path}/-/merge_requests/{id}", self.base)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ports_subgroups_and_relative_root() {
        let instance = Instance::custom("https://Code.Example.org:8443/gitlab/").unwrap();
        for remote in [
            "https://name:pass@code.example.org:8443/gitlab/g/sub/r.git",
            "git@code.example.org:g/sub/r.git",
            "ssh://git@code.example.org:2222/g/sub/r.git",
        ] {
            assert_eq!(
                instance.describe(remote).unwrap(),
                "GitLab (https://code.example.org:8443/gitlab) · g/sub/r"
            );
        }
        assert!(instance.list("g/sub/r").starts_with(
            "https://code.example.org:8443/gitlab/api/v4/projects/g%2Fsub%2Fr/merge_requests?"
        ));
        assert_eq!(
            instance.link("g/sub/r", 7),
            "https://code.example.org:8443/gitlab/g/sub/r/-/merge_requests/7"
        );
        assert_ne!(
            instance.token,
            Instance::resolve("GitLab", None).unwrap().token
        );
        for remote in [
            "git@code.example.org.evil:g/r",
            "https://code.example.org/gitlab/g/r",
            "https://code.example.org:8443/gitlab2/g/r",
            "https://code.example.org:8443@evil.org/gitlab/g/r",
        ] {
            assert!(instance.describe(remote).is_none());
        }
    }
    #[test]
    fn rejects_invalid_config() {
        for value in [
            "http://example.org",
            "https://user:pass@example.org",
            "https://example.org/?token=abc",
            "https://example.org/#frag",
        ] {
            assert!(Instance::custom(value).is_none());
        }
    }
}
