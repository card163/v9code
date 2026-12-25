//! Sending the sign-in code to a phone.

use std::collections::BTreeMap;

use base64::{engine::general_purpose::STANDARD, Engine};
use hmac::{Hmac, Mac};
use sha1::Sha1;

use crate::config::SmsConfig;

const ALIYUN_ENDPOINT: &str = "https://dysmsapi.aliyuncs.com/";

/// Percent-encoding as Alibaba Cloud's signature wants it: letters, digits and `-_.~` stay, all else is `%XX`.
pub fn percent(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// The `Signature` of an Alibaba Cloud RPC request (signature version 1.0, HMAC-SHA1) with a POST.
pub fn aliyun_signature(secret: &str, params: &BTreeMap<String, String>) -> String {
    let canonical: Vec<String> = params.iter().map(|(k, v)| format!("{}={}", percent(k), percent(v))).collect();
    let to_sign = format!("POST&{}&{}", percent("/"), percent(&canonical.join("&")));
    let mut mac = Hmac::<Sha1>::new_from_slice(format!("{secret}&").as_bytes()).expect("HMAC takes any key length");
    mac.update(to_sign.as_bytes());
    STANDARD.encode(mac.finalize().into_bytes())
}

/// The parameters of the request that sends `code` to the mainland number `phone` (11 digits), unsigned.
pub fn aliyun_params(cfg: &SmsConfig, phone: &str, code: &str, timestamp: &str, nonce: &str) -> Option<BTreeMap<String, String>> {
    let SmsConfig::Aliyun { key_id, sign_name, template, .. } = cfg else { return None };
    let mut p = BTreeMap::new();
    for (k, v) in [
        ("AccessKeyId", key_id.as_str()),
        ("Action", "SendSms"),
        ("Format", "JSON"),
        ("PhoneNumbers", phone),
        ("RegionId", "cn-hangzhou"),
        ("SignName", sign_name.as_str()),
        ("SignatureMethod", "HMAC-SHA1"),
        ("SignatureNonce", nonce),
        ("SignatureVersion", "1.0"),
        ("TemplateCode", template.as_str()),
        ("Timestamp", timestamp),
        ("Version", "2017-05-25"),
    ] {
        p.insert(k.to_string(), v.to_string());
    }
    p.insert("TemplateParam".into(), format!("{{\"code\":\"{code}\"}}"));
    Some(p)
}

/// Sends `code` to `phone` (`+86` and 11 digits). `Err` says what to tell the log, not the user.
pub async fn send_code(cfg: &SmsConfig, http: &reqwest::Client, endpoint: Option<&str>, phone: &str, code: &str) -> Result<(), String> {
    match cfg {
        SmsConfig::Log => {
            tracing::warn!("SMS code for {phone} (log provider, nothing was sent): {code}");
            Ok(())
        }
        SmsConfig::Aliyun { key_secret, .. } => {
            let local = phone.strip_prefix("+86").unwrap_or(phone);
            let timestamp = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
            let mut params = aliyun_params(cfg, local, code, &timestamp, &uuid::Uuid::new_v4().to_string()).ok_or("not an Aliyun config")?;
            let signature = aliyun_signature(key_secret, &params);
            params.insert("Signature".into(), signature);
            let reply = http.post(endpoint.unwrap_or(ALIYUN_ENDPOINT)).form(&params).send().await.map_err(|e| format!("request failed: {e}"))?;
            let body: serde_json::Value = reply.json().await.map_err(|e| format!("unreadable answer: {e}"))?;
            match body["Code"].as_str() {
                Some("OK") => Ok(()),
                other => Err(format!("Aliyun refused: {} {}", other.unwrap_or("?"), body["Message"].as_str().unwrap_or(""))),
            }
        }
    }
}

/// `13800138000`, `+86 138-0013-8000`, `8613800138000` → `+8613800138000`. Mainland mobile numbers only.
pub fn normalize_phone(input: &str) -> Option<String> {
    let digits: String = input.chars().filter(|c| !matches!(c, ' ' | '-' | '(' | ')')).collect();
    let local = match digits.strip_prefix("+86").or_else(|| digits.strip_prefix("0086")) {
        Some(rest) => rest.to_string(),
        None if digits.len() == 13 && digits.starts_with("86") => digits[2..].to_string(),
        None => digits,
    };
    let mobile = local.len() == 11 && local.bytes().all(|b| b.is_ascii_digit()) && local.starts_with('1') && matches!(local.as_bytes()[1], b'3'..=b'9');
    mobile.then(|| format!("+86{local}"))
}

/// `+8613800138000` → `138****8000`, for showing to the owner.
pub fn mask_phone(phone: &str) -> String {
    let local = phone.strip_prefix("+86").unwrap_or(phone);
    if local.len() == 11 {
        format!("{}****{}", &local[..3], &local[7..])
    } else {
        "****".into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_accepted_in_the_forms_people_write_them() {
        for ok in ["13800138000", "+8613800138000", "+86 138 0013 8000", "86-138-0013-8000", "008613800138000", " (138)0013-8000 "] {
            assert_eq!(normalize_phone(ok).as_deref(), Some("+8613800138000"), "{ok}");
        }
        for bad in ["", "1380013800", "138001380000", "12800138000", "23800138000", "+1 415 555 0100", "1380013800a", "+8513800138000", "13800138000;DROP"] {
            assert_eq!(normalize_phone(bad), None, "{bad}");
        }
        assert_eq!(mask_phone("+8613800138000"), "138****8000");
        assert_eq!(mask_phone("junk"), "****");
    }

    #[test]
    fn percent_encoding_follows_the_cloud_rules() {
        assert_eq!(percent("a b*c~d-e_f.g/h+i=j&k:l"), "a%20b%2Ac~d-e_f.g%2Fh%2Bi%3Dj%26k%3Al");
        assert_eq!(percent("签名"), "%E7%AD%BE%E5%90%8D");
        assert_eq!(percent("{\"code\":\"123456\"}"), "%7B%22code%22%3A%22123456%22%7D");
    }

    /// The expected value comes from `openssl dgst -sha1 -hmac 'secret&' -binary | base64` on the same string to sign.
    #[test]
    fn the_signature_matches_openssl() {
        let cfg = SmsConfig::Aliyun { key_id: "LTAItestid".into(), key_secret: "secret".into(), sign_name: "V9 Code".into(), template: "SMS_123456789".into() };
        let params = aliyun_params(&cfg, "13800138000", "123456", "2026-12-25T08:00:00Z", "nonce-1").unwrap();
        assert_eq!(aliyun_signature("secret", &params), "D61YcMJCMIRyDpNm9Qeqk1xRJ9A=");
    }

    #[test]
    fn the_request_carries_what_the_service_needs() {
        let cfg = SmsConfig::Aliyun { key_id: "id".into(), key_secret: "s".into(), sign_name: "V9 Code".into(), template: "SMS_1".into() };
        let p = aliyun_params(&cfg, "13800138000", "654321", "t", "n").unwrap();
        assert_eq!(p["Action"], "SendSms");
        assert_eq!(p["PhoneNumbers"], "13800138000");
        assert_eq!(p["TemplateParam"], "{\"code\":\"654321\"}");
        assert!(!p.contains_key("Signature") && !p.values().any(|v| v == "s"), "the secret is never a parameter");
        assert!(aliyun_params(&SmsConfig::Log, "1", "1", "t", "n").is_none());
    }
}
