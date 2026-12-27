// APNs, FCM and EMAS destinations are fixed. Never log request URLs, JWTs, keys or device tokens.
use super::{Job, Outcome};
use jsonwebtoken::{encode, Algorithm, EncodingKey, Header};
use reqwest::{Client, RequestBuilder};
use serde_json::{json, Value};
use std::{env, fs, time::Duration};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

enum Credentials {
    Emas(super::emas::Config),
    Apple {
        team: String,
        kid: String,
        key: EncodingKey,
        host: &'static str,
    },
    Google {
        project: String,
        email: String,
        key: EncodingKey,
    },
}
pub(super) struct Provider {
    http: Client,
    credentials: Credentials,
    bearer: String,
    renew_at: i64,
}
fn required(name: &str) -> Result<String> {
    let value = env::var(name)?;
    if value.trim().is_empty() {
        return Err("missing push setting".into());
    }
    Ok(value)
}
pub(super) fn title(kind: &str) -> &'static str {
    match kind {
        "join" | "review" => "有新的审批消息",
        "mention" => "有人在团队中提到了你",
        "todo" => "有新的待办更新",
        "comment" => "你关注的事项有新评论",
        _ => "有新的团队动态",
    }
}
fn payload(apple: bool, token: &str, kind: &str, ttl: i64) -> Value {
    let body = title(kind);
    if apple {
        json!({"aps":{"alert":{"title":"V9","body":body},"sound":"default"},"screen":"messages"})
    } else {
        json!({"message":{"token":token,"notification":{"title":"V9","body":body},"data":{"screen":"messages"},"android":{"priority":"high","ttl":format!("{ttl}s"),"notification":{"channel_id":"teams"}}}})
    }
}
fn classify(apple: bool, status: u16, body: &Value, wait: u64) -> Outcome {
    if status == 200 {
        return Outcome::Delivered;
    }
    let unregistered = body["error"]["details"]
        .as_array()
        .is_some_and(|d| d.iter().any(|x| x["errorCode"] == "UNREGISTERED"));
    if (apple && status == 410) || (!apple && status == 404 && unregistered) {
        return Outcome::Invalid;
    }
    if status == 429 {
        return Outcome::Retry(wait.max(60));
    }
    if status >= 500 || matches!(status, 401 | 403 | 408) {
        return Outcome::Retry(wait);
    }
    Outcome::Rejected
}
impl Provider {
    pub(super) fn load(name: &str) -> Result<Self> {
        let credentials = match name {
            "emas" => {
                let app_key = required("V9P_EMAS_APP_KEY")?;
                app_key.parse::<u64>()?;
                Credentials::Emas(super::emas::Config {
                    app_key,
                    access_id: required("V9P_EMAS_ACCESS_KEY_ID")?,
                    secret: fs::read_to_string(required("V9P_EMAS_SECRET_FILE")?)?
                        .trim()
                        .to_owned(),
                })
            }
            "apns" => {
                let host = match required("V9P_APNS_ENV")?.as_str() {
                    "production" => "api.push.apple.com",
                    "sandbox" => "api.sandbox.push.apple.com",
                    _ => return Err("invalid APNs environment".into()),
                };
                Credentials::Apple {
                    team: required("V9P_APNS_TEAM")?,
                    kid: required("V9P_APNS_KEY_ID")?,
                    key: EncodingKey::from_ec_pem(&fs::read(required("V9P_APNS_KEY_FILE")?)?)?,
                    host,
                }
            }
            "fcm" => {
                let file: Value =
                    serde_json::from_slice(&fs::read(required("V9P_FCM_SERVICE_FILE")?)?)?;
                let project = file["project_id"].as_str().ok_or("project")?.to_owned();
                if project.is_empty()
                    || !project
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-')
                {
                    return Err("invalid project".into());
                }
                Credentials::Google {
                    project,
                    email: file["client_email"].as_str().ok_or("email")?.into(),
                    key: EncodingKey::from_rsa_pem(
                        file["private_key"].as_str().ok_or("key")?.as_bytes(),
                    )?,
                }
            }
            _ => return Err("unknown provider".into()),
        };
        let http = Client::builder()
            .https_only(true)
            .timeout(Duration::from_secs(12))
            .connect_timeout(Duration::from_secs(6))
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        Ok(Self {
            http,
            credentials,
            bearer: String::new(),
            renew_at: 0,
        })
    }
    async fn refresh(&mut self, ts: i64) -> Result<()> {
        if self.renew_at > ts {
            return Ok(());
        }
        match &self.credentials {
            Credentials::Emas(_) => return Ok(()),
            Credentials::Apple { team, kid, key, .. } => {
                let mut header = Header::new(Algorithm::ES256);
                header.kid = Some(kid.clone());
                self.bearer = encode(&header, &json!({"iss":team,"iat":ts}), key)?;
                self.renew_at = ts + 2700;
            }
            Credentials::Google { email, key, .. } => {
                let aud = "https://oauth2.googleapis.com/token";
                let assertion = encode(
                    &Header::new(Algorithm::RS256),
                    &json!({"iss":email,"scope":"https://www.googleapis.com/auth/firebase.messaging","aud":aud,"iat":ts,"exp":ts+3600}),
                    key,
                )?;
                let auth: Value = self
                    .http
                    .post(aud)
                    .form(&[
                        ("grant_type", "urn:ietf:params:oauth:grant-type:jwt-bearer"),
                        ("assertion", assertion.as_str()),
                    ])
                    .send()
                    .await?
                    .error_for_status()?
                    .json()
                    .await?;
                self.bearer = auth["access_token"]
                    .as_str()
                    .ok_or("missing access token")?
                    .to_string();
                self.renew_at = ts + auth["expires_in"].as_i64().unwrap_or(3600) - 120;
            }
        }
        Ok(())
    }
    fn request(&self, job: &Job, ttl: i64) -> RequestBuilder {
        match &self.credentials {
            Credentials::Emas(config) => return config.request(&self.http, job),
            Credentials::Apple { host, .. } => self
                .http
                .post(format!("https://{host}/3/device/{}", job.token))
                .version(reqwest::Version::HTTP_2)
                .header("apns-topic", "hk.v8.v9.mobile")
                .header("apns-push-type", "alert")
                .header(
                    "apns-expiration",
                    job.expires.and_utc().timestamp().to_string(),
                )
                .header("apns-collapse-id", format!("v9-{}", job.id))
                .json(&payload(true, &job.token, &job.kind, ttl)),
            Credentials::Google { project, .. } => self
                .http
                .post(format!(
                    "https://fcm.googleapis.com/v1/projects/{project}/messages:send"
                ))
                .json(&{
                    let mut message = payload(false, &job.token, &job.kind, ttl);
                    message["message"]["android"]["notification"]["tag"] =
                        json!(format!("v9-{}", job.id));
                    message
                }),
        }
        .bearer_auth(&self.bearer)
    }
    pub(super) async fn send(&mut self, db: &sqlx::MySqlPool, job: &Job) -> Result<Outcome> {
        self.refresh(chrono::Utc::now().timestamp()).await?;
        // OAuth may take seconds. Recheck the registration after refreshing, before delivery.
        let valid:Option<u64>=sqlx::query_scalar("SELECT q.id FROM mobile_outbox q JOIN mobile_push p ON p.session_id=q.session_id JOIN sessions s ON s.id=p.session_id WHERE q.id=? AND q.attempts=? AND p.token_hash=? AND s.expires_at>?")
        .bind(job.id).bind(job.attempts+1).bind(crate::util::sha256(&job.token)).bind(crate::util::now()).fetch_optional(db).await?;
        if valid.is_none() {
            return Ok(Outcome::Rejected);
        }
        let ttl = (job.expires - crate::util::now()).num_seconds();
        if ttl <= 0 || (matches!(self.credentials, Credentials::Emas(_)) && ttl < 6) {
            return Ok(Outcome::Rejected);
        }
        let response = self.request(job, ttl).send().await?;
        let status = response.status().as_u16();
        let apple = matches!(self.credentials, Credentials::Apple { .. });
        let wait = response
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok()?.parse::<u64>().ok())
            .unwrap_or(0);
        let body = response.json::<Value>().await.unwrap_or_default();
        if matches!(self.credentials, Credentials::Emas(_)) {
            return Ok(super::emas::classify(status, &body, wait));
        }
        if status == 401 || body["reason"] == "ExpiredProviderToken" {
            self.renew_at = 0
        }
        Ok(classify(apple, status, &body, wait))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn request_contracts() {
        let job = Job {
            id: 1,
            session_id: 2,
            token: "abcd".repeat(16),
            kind: "join".into(),
            attempts: 0,
            expires: crate::util::now() + chrono::Duration::minutes(10),
        };
        for apple in [true, false] {
            let key = EncodingKey::from_secret(b"unused-test-placeholder");
            let credentials = if apple {
                Credentials::Apple {
                    team: String::new(),
                    kid: String::new(),
                    key,
                    host: "api.sandbox.push.apple.com",
                }
            } else {
                Credentials::Google {
                    project: "v9-example".into(),
                    email: String::new(),
                    key,
                }
            };
            let provider = Provider {
                http: Client::new(),
                credentials,
                bearer: "testonly".into(),
                renew_at: 0,
            };
            let request = provider.request(&job, 600).build().unwrap();
            assert_eq!(request.headers()["authorization"], "Bearer testonly");
            if apple {
                assert_eq!(request.version(), reqwest::Version::HTTP_2);
                assert_eq!(request.headers()["apns-topic"], "hk.v8.v9.mobile");
                assert_eq!(request.headers()["apns-push-type"], "alert");
                assert_eq!(request.url().host_str(), Some("api.sandbox.push.apple.com"));
            } else {
                assert_eq!(
                    request.url().as_str(),
                    "https://fcm.googleapis.com/v1/projects/v9-example/messages:send"
                );
            }
        }
    }
    #[test]
    fn provider_responses() {
        let gone = json!({"error":{"details":[{"errorCode":"UNREGISTERED"}]}});
        assert_eq!(classify(false, 404, &gone, 0), Outcome::Invalid);
        assert_eq!(classify(false, 404, &Value::Null, 0), Outcome::Rejected);
        assert_eq!(classify(true, 410, &Value::Null, 0), Outcome::Invalid);
        assert_eq!(classify(true, 200, &Value::Null, 0), Outcome::Delivered);
        assert_eq!(classify(false, 429, &Value::Null, 120), Outcome::Retry(120));
        assert_eq!(classify(false, 429, &Value::Null, 0), Outcome::Retry(60));
        assert_eq!(classify(true, 503, &Value::Null, 0), Outcome::Retry(0));
    }
    #[test]
    fn private_notification() {
        for apple in [true, false] {
            let p = payload(apple, "device", "private comment text", 45);
            assert!(!p.to_string().contains("private comment text"));
            if apple {
                assert_eq!(p["screen"], "messages");
                assert!(!p.to_string().contains("device"))
            } else {
                assert_eq!(p["message"]["android"]["ttl"], "45s");
                assert_eq!(p["message"]["data"]["screen"], "messages")
            }
        }
    }
}
