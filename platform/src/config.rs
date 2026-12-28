use std::net::SocketAddr;

#[derive(Clone)]
pub struct OAuthApp {
    pub client_id: String,
    pub client_secret: String,
    /// Outbound proxy for this provider's API calls (`http://`, `https://`, `socks5://`).
    /// Google is not reachable from mainland China, so it usually needs one.
    pub proxy: Option<String>,
}

/// How sign-in codes are sent to phones.
#[derive(Clone)]
pub enum SmsConfig {
    /// Writes the code to the log instead of sending it. For trying things out only: anyone who reads the log has the codes.
    Log,
    Aliyun { key_id: String, key_secret: String, sign_name: String, template: String },
}

/// Tencent Cloud COS: where the pictures of accounts are kept (a bucket that anyone may read).
#[derive(Clone)]
pub struct CosConfig {
    pub bucket: String,
    pub region: String,
    pub secret_id: String,
    pub secret_key: String,
    /// Where the pictures are read from: the bucket's own address, or a CDN / custom domain in front of it.
    pub base_url: String,
}

impl CosConfig {
    /// The address files are written to.
    pub fn host(&self) -> String {
        format!("{}.cos.{}.myqcloud.com", self.bucket, self.region)
    }
}

#[derive(Clone)]
pub struct Config {
    pub bind: SocketAddr,
    /// Public base URL without a trailing slash; OAuth callbacks are built from it.
    pub public_url: String,
    pub database_url: String,
    pub github: Option<OAuthApp>,
    pub google: Option<OAuthApp>,
    /// Believe `X-Forwarded-For` (set when running behind nginx).
    pub trust_proxy: bool,
    pub session_days: i64,
    pub allow_registration: bool,
    /// Emails (lower case) that are made administrators when they sign in (`V9P_ADMINS`, comma separated).
    pub admins: Vec<String>,
    /// Email and password sign-in and registration. Off: accounts come from GitHub / Google only.
    pub password_auth: bool,
    /// Sign-in by phone number and SMS code; None leaves it off.
    pub sms: Option<SmsConfig>,
    /// Where the Aliyun request goes; only tests change it.
    pub sms_endpoint: Option<String>,
    /// Numbers that always get the same code and are sent no message (`+86…`): for app-store review and for testing.
    pub test_numbers: Vec<String>,
    pub test_code: Option<String>,
    /// UDP address for the built-in STUN server (`V9P_STUN_LISTEN`, e.g. 0.0.0.0:3478); None leaves it off.
    pub stun_listen: Option<SocketAddr>,
    /// STUN servers (`host:port`) the devices are told to use to find their public address (`V9P_STUN_SERVERS`).
    pub stun_servers: Vec<String>,
    /// Object storage for account pictures; None: pictures cannot be uploaded.
    pub cos: Option<CosConfig>,
}

fn var(name: &str) -> Option<String> {
    std::env::var(name).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}

fn flag(name: &str, default: bool) -> bool {
    match var(name).map(|v| v.to_ascii_lowercase()) {
        Some(v) => matches!(v.as_str(), "1" | "true" | "yes" | "on"),
        None => default,
    }
}

fn cos() -> Result<Option<CosConfig>, String> {
    let Some(bucket) = var("V9P_COS_BUCKET") else { return Ok(None) };
    let need = |name: &str| var(name).ok_or_else(|| format!("{name} is required when V9P_COS_BUCKET is set"));
    let region = need("V9P_COS_REGION")?;
    let mut cfg = CosConfig { bucket, region, secret_id: need("V9P_COS_SECRET_ID")?, secret_key: need("V9P_COS_SECRET_KEY")?, base_url: String::new() };
    cfg.base_url = var("V9P_COS_BASE_URL").map(|u| u.trim_end_matches('/').to_string()).unwrap_or_else(|| format!("https://{}", cfg.host()));
    if !cfg.base_url.starts_with("https://") {
        return Err("V9P_COS_BASE_URL must start with https://".into());
    }
    Ok(Some(cfg))
}

fn oauth(prefix: &str) -> Result<Option<OAuthApp>, String> {
    let id = var(&format!("V9P_{prefix}_CLIENT_ID"));
    let secret = var(&format!("V9P_{prefix}_CLIENT_SECRET"));
    match (id, secret) {
        (Some(client_id), Some(client_secret)) => Ok(Some(OAuthApp {
            client_id,
            client_secret,
            proxy: var(&format!("V9P_{prefix}_PROXY")),
        })),
        (None, None) => Ok(None),
        _ => Err(format!("V9P_{prefix}_CLIENT_ID and V9P_{prefix}_CLIENT_SECRET must be set together")),
    }
}

/// `V9P_SMS_TEST_NUMBERS` (comma separated) and `V9P_SMS_TEST_CODE` (six digits): both or neither.
fn test_numbers() -> Result<(Vec<String>, Option<String>), String> {
    let list = var("V9P_SMS_TEST_NUMBERS");
    let code = var("V9P_SMS_TEST_CODE");
    match (list, code) {
        (None, None) => Ok((Vec::new(), None)),
        (Some(list), Some(code)) => {
            if code.len() != 6 || !code.bytes().all(|b| b.is_ascii_digit()) {
                return Err("V9P_SMS_TEST_CODE must be six digits".into());
            }
            let numbers: Result<Vec<String>, String> = list
                .split(',')
                .map(|n| crate::sms::normalize_phone(n).ok_or_else(|| format!("V9P_SMS_TEST_NUMBERS: {n:?} is not a mainland mobile number")))
                .collect();
            Ok((numbers?, Some(code)))
        }
        _ => Err("V9P_SMS_TEST_NUMBERS and V9P_SMS_TEST_CODE must be set together".into()),
    }
}

fn sms() -> Result<Option<SmsConfig>, String> {
    match var("V9P_SMS_PROVIDER").map(|v| v.to_ascii_lowercase()).as_deref() {
        None | Some("") | Some("off") => Ok(None),
        Some("log") => Ok(Some(SmsConfig::Log)),
        Some("aliyun") => {
            let need = |name: &str| var(name).ok_or_else(|| format!("{name} is required with V9P_SMS_PROVIDER=aliyun"));
            Ok(Some(SmsConfig::Aliyun {
                key_id: need("V9P_ALIYUN_ACCESS_KEY_ID")?,
                key_secret: need("V9P_ALIYUN_ACCESS_KEY_SECRET")?,
                sign_name: need("V9P_ALIYUN_SMS_SIGN")?,
                template: need("V9P_ALIYUN_SMS_TEMPLATE")?,
            }))
        }
        Some(other) => Err(format!("V9P_SMS_PROVIDER {other:?}: use aliyun, log or off")),
    }
}

impl Config {
    /// Phone sign-in works: an SMS service is set up, or at least the test numbers are.
    pub fn phone_enabled(&self) -> bool {
        self.sms.is_some() || !self.test_numbers.is_empty()
    }

    pub fn from_env() -> Result<Config, String> {
        let bind = var("V9P_BIND").unwrap_or_else(|| "127.0.0.1:8780".into());
        let bind = bind.parse().map_err(|e| format!("V9P_BIND {bind:?}: {e}"))?;
        let public_url = var("V9P_PUBLIC_URL").unwrap_or_else(|| "http://127.0.0.1:8780".into());
        let public_url = public_url.trim_end_matches('/').to_string();
        if !public_url.starts_with("http://") && !public_url.starts_with("https://") {
            return Err("V9P_PUBLIC_URL must start with http:// or https://".into());
        }
        let database_url = var("V9P_DATABASE_URL").ok_or("V9P_DATABASE_URL is required (mysql://user:pass@host/db)")?;
        let session_days = match var("V9P_SESSION_DAYS") {
            Some(v) => v.parse::<i64>().map_err(|e| format!("V9P_SESSION_DAYS: {e}"))?.clamp(1, 3650),
            None => 90,
        };
        Ok(Config {
            bind,
            public_url,
            database_url,
            github: oauth("GITHUB")?,
            google: oauth("GOOGLE")?,
            trust_proxy: flag("V9P_TRUST_PROXY", false),
            session_days,
            allow_registration: flag("V9P_ALLOW_REGISTRATION", true),
            admins: var("V9P_ADMINS").map(|v| v.split(',').map(|s| s.trim().to_lowercase()).filter(|s| !s.is_empty()).collect()).unwrap_or_default(),
            password_auth: flag("V9P_PASSWORD_AUTH", false),
            sms: sms()?,
            sms_endpoint: var("V9P_ALIYUN_ENDPOINT"),
            test_numbers: test_numbers()?.0,
            test_code: test_numbers()?.1,
            stun_listen: match var("V9P_STUN_LISTEN") {
                Some(v) => Some(v.parse().map_err(|e| format!("V9P_STUN_LISTEN {v:?}: {e}"))?),
                None => None,
            },
            cos: cos()?,
            stun_servers: var("V9P_STUN_SERVERS").map(|v| v.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect()).unwrap_or_default(),
        })
    }
}
