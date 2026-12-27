use super::gitlab;
use serde_json::{Value, json};
use std::{process::Command, time::Duration};

#[derive(Debug)]
pub(super) struct Pull {
    pub id: u64,
    pub sha: String,
    pub title: String,
    pub author: String,
    pub state: String,
    pub review: String,
    pub source: String,
    pub target: String,
    pub url: String,
}
impl Pull {
    pub fn publish(&self, pid: u64) -> Value {
        let source = if self.source == self.target {
            format!("fork:{}", self.source)
        } else {
            self.source.clone()
        };
        json!({"op":"publish","project":pid,"kind":"PR","title":format!("#{} {}",self.id,self.title).chars().take(160).collect::<String>(),"body":self.url,"source":source,"target":self.target})
    }
}

pub(super) fn fetch(repo: &str, config: Option<&gitlab::Instance>) -> Result<Vec<Pull>, String> {
    let (provider, path) = repo.split_once(" · ").ok_or("无法识别仓库")?;
    let instance = gitlab::Instance::resolve(provider, config);
    if !path.split('/').all(|s| {
        !matches!(s, "" | "." | "..")
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    }) || path.split('/').count() < 2
        || (instance.is_none() && path.split('/').count() != 2)
    {
        return Err("不支持此仓库路径".into());
    }
    let (api, token) = match provider {
        "GitHub" => {
            if let Ok(data) = github_cli(path) {
                return parse(provider, path, &data, config);
            }
            (
                format!(
                    "https://api.github.com/repos/{path}/pulls?state=all&sort=updated&per_page=100"
                ),
                "GITHUB_TOKEN",
            )
        }
        _ if instance.is_some() => {
            let gl = instance.as_ref().unwrap();
            (gl.list(path), gl.token)
        }
        "Gitee" => (
            format!(
                "https://gitee.com/api/v5/repos/{path}/pulls?state=all&sort=updated&per_page=100"
            ),
            "GITEE_TOKEN",
        ),
        "Bitbucket" => (
            format!(
                "https://api.bitbucket.org/2.0/repositories/{path}/pullrequests?state=OPEN&state=MERGED&state=DECLINED&state=SUPERSEDED&sort=-updated_on&pagelen=50"
            ),
            "BITBUCKET_TOKEN",
        ),
        _ => return Err(gitlab::SETUP.into()),
    };
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(20)))
        .max_redirects(0)
        .http_status_as_error(false)
        .build()
        .into();
    let mut req = agent
        .get(&api)
        .header("User-Agent", "V9Code")
        .header("Accept", "application/json");
    if let Some(key) = instance
        .as_ref()
        .map(|gl| gl.secret.clone())
        .or_else(|| std::env::var(token).ok())
        .filter(|k| !k.trim().is_empty())
    {
        req = req.header("Authorization", format!("Bearer {}", key.trim()));
    }
    let mut response = req
        .call()
        .map_err(|_| format!("无法连接 {provider}，请检查网络"))?;
    match response.status().as_u16() {
        200 => {}
        401 | 403 | 404 if token == gitlab::TOKEN => {
            return Err("请检查仓库地址和「设置 → 自建 GitLab」中的令牌权限".into());
        }
        401 | 403 | 404 => {
            return Err(format!(
                "请检查仓库地址、读取权限或请求额度。可配置 {token}{}",
                if provider == "GitHub" {
                    "，或使用 gh auth login 登录"
                } else {
                    ""
                }
            ));
        }
        429 => return Err("请求过于频繁，请稍后重试".into()),
        n => return Err(format!("{provider} 请求失败（{n}）")),
    }
    let body = response
        .body_mut()
        .with_config()
        .limit(16 * 1024 * 1024)
        .read_to_string()
        .map_err(|_| "读取远程 PR 失败")?;
    let data: Value = serde_json::from_str(&body).map_err(|_| "远程 PR 响应格式错误")?;
    parse(provider, path, &data, config)
}

pub(super) fn gh() -> Command {
    let mut exe = "gh";
    #[cfg(target_os = "macos")]
    for bin in ["/opt/homebrew/bin/gh", "/usr/local/bin/gh"] {
        if std::path::Path::new(bin).is_file() {
            exe = bin;
            break;
        }
    }
    let mut cmd = Command::new(exe);
    cmd.env("GH_PROMPT_DISABLED", "1")
        .env("GH_NO_UPDATE_NOTIFIER", "1");
    cmd
}
fn github_cli(path: &str) -> Result<Value, ()> {
    let out = gh()
        .args([
            "pr",
            "list",
            "--repo",
            &format!("github.com/{path}"),
            "--state",
            "all",
            "--limit",
            "100",
            "--json",
            "number,title,author,headRefOid,headRefName,baseRefName,state,isDraft,reviewDecision",
        ])
        .output()
        .map_err(|_| ())?;
    if !out.status.success() {
        return Err(());
    }
    serde_json::from_slice(&out.stdout).map_err(|_| ())
}

fn parse(
    provider: &str,
    path: &str,
    data: &Value,
    config: Option<&gitlab::Instance>,
) -> Result<Vec<Pull>, String> {
    let instance = gitlab::Instance::resolve(provider, config);
    let items = if provider == "Bitbucket" {
        &data["values"]
    } else {
        data
    };
    items
        .as_array()
        .ok_or("远程 PR 列表格式错误")?
        .iter()
        .map(|v| {
            let field = |keys: &[&str]| {
                keys.iter()
                    .find_map(|k| v.pointer(k)?.as_str())
                    .unwrap_or("")
            };
            let id = ["number", "iid", "id"]
                .iter()
                .find_map(|k| v[k].as_u64())
                .ok_or("远程 PR 编号缺失")?;
            let url = match provider {
                "GitHub" => format!("https://github.com/{path}/pull/{id}"),
                _ if instance.is_some() => instance.as_ref().unwrap().link(path, id),
                "Gitee" => format!("https://gitee.com/{path}/pulls/{id}"),
                _ => format!("https://bitbucket.org/{path}/pull-requests/{id}"),
            };
            let state = if v["merged_at"].is_string() || v["merged"] == true {
                "已合并"
            } else {
                match field(&["/state"]).to_ascii_lowercase().as_str() {
                    "merged" => "已合并",
                    "closed" | "declined" | "superseded" => "已关闭",
                    "draft" => "草稿",
                    "open" | "opened"
                        if v["isDraft"] == true
                            || v["draft"] == true
                            || v["work_in_progress"] == true =>
                    {
                        "草稿"
                    }
                    "open" | "opened" => "进行中",
                    _ => "状态未知",
                }
            };
            let review = match field(&["/reviewDecision"]) {
                "APPROVED" => "审核通过",
                "CHANGES_REQUESTED" => "需修改",
                "REVIEW_REQUIRED" => "待审核",
                _ => "",
            };
            Ok(Pull {
                id,
                sha: field(&["/headRefOid", "/head/sha", "/sha", "/diff_refs/head_sha"]).into(),
                url,
                state: state.into(),
                review: review.into(),
                title: v["title"].as_str().ok_or("远程 PR 标题缺失")?.into(),
                author: field(&[
                    "/author/login",
                    "/user/login",
                    "/author/username",
                    "/author/display_name",
                ])
                .into(),
                source: field(&[
                    "/headRefName",
                    "/head/ref",
                    "/source_branch",
                    "/source/branch/name",
                ])
                .into(),
                target: field(&[
                    "/baseRefName",
                    "/base/ref",
                    "/target_branch",
                    "/destination/branch/name",
                ])
                .into(),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn providers_and_import() {
        for (provider, item, state) in [
            (
                "GitHub",
                json!({"number":3,"title":"fix","state":"OPEN","reviewDecision":"APPROVED","headRefName":"fix","baseRefName":"main"}),
                "进行中",
            ),
            (
                "GitHub",
                json!({"number":3,"title":"fix","state":"closed","merged_at":"date","head":{"ref":"fix"},"base":{"ref":"main"}}),
                "已合并",
            ),
            (
                "GitLab",
                json!({"iid":3,"id":42,"title":"fix","state":"opened","draft":true,"source_branch":"fix","target_branch":"main"}),
                "草稿",
            ),
            (
                "Gitee",
                json!({"number":3,"title":"fix","state":"closed","head":{"ref":"fix"},"base":{"ref":"main"}}),
                "已关闭",
            ),
            (
                "Bitbucket",
                json!({"id":3,"title":"fix","state":"MERGED","source":{"branch":{"name":"fix"}},"destination":{"branch":{"name":"main"}}}),
                "已合并",
            ),
        ] {
            let data = if provider == "Bitbucket" {
                json!({"values":[item]})
            } else {
                json!([item])
            };
            let row = parse(provider, "org/repo", &data, None).unwrap().remove(0);
            assert_eq!(row.state, state);
            assert_eq!(row.id, 3);
            assert_eq!(row.publish(10)["source"], "fix");
            assert_eq!(row.publish(10)["body"], row.url);
            if item["reviewDecision"] == "APPROVED" {
                assert_eq!(row.review, "审核通过");
            }
        }
    }
    #[test]
    fn reject_invalid_paths() {
        for repo in ["GitHub · ../repo", "GitHub · org/a?x", "custom · org/repo"] {
            assert!(fetch(repo, None).is_err());
        }
    }
}
