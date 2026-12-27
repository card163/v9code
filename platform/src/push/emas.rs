// EMAS RPC Push targets exactly one registered Android DeviceId.
use super::{provider::title, Job, Outcome};
use crate::sms::aliyun_signature;
use chrono::{SecondsFormat, Utc};
use serde_json::{json, Value};
use std::collections::BTreeMap;

pub(super) struct Config {
    pub app_key: String,
    pub access_id: String,
    pub secret: String,
}
impl Config {
    pub fn request(&self, http: &reqwest::Client, job: &Job) -> reqwest::RequestBuilder {
        let mut params = BTreeMap::<String, String>::from_iter(
            [
                ("Action", "Push"),
                ("Version", "2016-08-01"),
                ("RegionId", "cn-hangzhou"),
                ("Format", "JSON"),
                ("SignatureMethod", "HMAC-SHA1"),
                ("SignatureVersion", "1.0"),
                ("PushType", "NOTICE"),
                ("DeviceType", "ANDROID"),
                ("Target", "DEVICE"),
                ("StoreOffline", "true"),
                ("AndroidNotificationChannel", "teams"),
                ("AndroidOpenType", "APPLICATION"),
                ("AndroidPopupActivity", "hk.v8.v9.EmasPopupActivity"),
                ("AndroidPopupTitle", "V9"),
                ("Title", "V9"),
                ("Body", title(&job.kind)),
                ("AndroidPopupBody", title(&job.kind)),
                ("AppKey", &self.app_key),
                ("AccessKeyId", &self.access_id),
                ("TargetValue", &job.token),
            ]
            .into_iter()
            .map(|(k, v)| (k.into(), v.to_owned())),
        );
        let id = format!("v9-{}", job.id);
        params.insert("JobKey".into(), id.clone());
        params.insert(
            "AndroidExtParameters".into(),
            json!({"screen":"messages","event":id}).to_string(),
        );
        params.insert(
            "AndroidNotificationNotifyId".into(),
            (1 + job.id % 2147483646).to_string(),
        );
        params.insert(
            "Timestamp".into(),
            Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true),
        );
        params.insert(
            "ExpireTime".into(),
            job.expires
                .and_utc()
                .to_rfc3339_opts(SecondsFormat::Secs, true),
        );
        params.insert("SignatureNonce".into(), uuid::Uuid::new_v4().to_string());
        let signature = aliyun_signature(&self.secret, &params);
        params.insert("Signature".into(), signature);
        http.post("https://cloudpush.aliyuncs.com/").form(&params)
    }
}
pub(super) fn classify(status: u16, body: &Value, wait: u64) -> Outcome {
    let code = body["Code"].as_str().unwrap_or_default();
    if status == 200 && body["MessageId"].as_str().is_some_and(|v| !v.is_empty()) {
        return Outcome::Delivered;
    }
    if status == 429 || code.starts_with("Throttling") {
        return Outcome::Retry(wait.max(60));
    }
    if status >= 500 || matches!(status, 200 | 401 | 403 | 408) || code.starts_with("InternalError")
    {
        return Outcome::Retry(wait);
    }
    Outcome::Rejected
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn signed_single_device_notice() {
        let cfg = Config {
            app_key: "1000".into(),
            access_id: "test".into(),
            secret: "never-in-body".into(),
        };
        let job = Job {
            id: 42,
            session_id: 7,
            token: "demo_device_id".into(),
            kind: "mention".into(),
            attempts: 0,
            expires: crate::util::now() + chrono::Duration::minutes(5),
        };
        let http = reqwest::Client::new();
        let make = || {
            let req = cfg.request(&http, &job).build().unwrap();
            assert_eq!(req.url().as_str(), "https://cloudpush.aliyuncs.com/");
            let bytes = req.body().unwrap().as_bytes().unwrap();
            let mut params: BTreeMap<String, String> =
                url::form_urlencoded::parse(bytes).into_owned().collect();
            let signature = params.remove("Signature").unwrap();
            assert_eq!(signature, aliyun_signature(&cfg.secret, &params));
            assert!(!params.values().any(|v| v.contains(&cfg.secret)));
            assert_eq!(params["TargetValue"], job.token);
            assert_eq!(params["Target"], "DEVICE");
            assert_eq!(params["AndroidNotificationChannel"], "teams");
            assert_eq!(params["AndroidPopupActivity"], "hk.v8.v9.EmasPopupActivity");
            params
        };
        let (a, b) = (make(), make());
        assert_eq!(a["JobKey"], b["JobKey"]);
        assert_eq!(
            a["AndroidNotificationNotifyId"],
            b["AndroidNotificationNotifyId"]
        );
        assert_ne!(a["SignatureNonce"], b["SignatureNonce"]);
        assert_eq!(
            classify(200, &json!({"MessageId":"123"}), 0),
            Outcome::Delivered
        );
        assert_eq!(
            classify(400, &json!({"Code":"Throttling.User"}), 0),
            Outcome::Retry(60)
        );
        assert_eq!(
            classify(400, &json!({"Code":"InvalidParameter"}), 0),
            Outcome::Rejected
        );
    }
}
