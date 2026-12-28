//! Tencent Cloud COS (object storage): the pictures of accounts are files there. Requests are signed with the
//! V5 scheme (HMAC-SHA1 over the method, the path and the host).
use hmac::{Hmac, Mac};
use sha1::{Digest, Sha1};

use crate::config::CosConfig;

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn hmac_hex(key: &[u8], message: &[u8]) -> String {
    let mut mac = Hmac::<Sha1>::new_from_slice(key).expect("HMAC takes any key length");
    mac.update(message);
    hex(&mac.finalize().into_bytes())
}

/// The `Authorization` header for a request to `path` (starting with `/`), valid from `start` for `ttl` seconds.
pub fn authorization(cfg: &CosConfig, method: &str, path: &str, start: u64, ttl: u64) -> String {
    let time = format!("{start};{}", start + ttl);
    let sign_key = hmac_hex(cfg.secret_key.as_bytes(), time.as_bytes());
    let request = format!("{}\n{path}\n\nhost={}\n", method.to_lowercase(), cfg.host());
    let to_sign = format!("sha1\n{time}\n{}\n", hex(&Sha1::digest(request.as_bytes())));
    let signature = hmac_hex(sign_key.as_bytes(), to_sign.as_bytes());
    format!(
        "q-sign-algorithm=sha1&q-ak={}&q-sign-time={time}&q-key-time={time}&q-header-list=host&q-url-param-list=&q-signature={signature}",
        cfg.secret_id
    )
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Where a stored file is read from.
pub fn public_url(cfg: &CosConfig, key: &str) -> String {
    format!("{}/{key}", cfg.base_url)
}

/// The key of a file of ours, from its address.
pub fn key_of<'a>(cfg: &CosConfig, url: &'a str) -> Option<&'a str> {
    url.strip_prefix(cfg.base_url.as_str())?.strip_prefix('/').map(|k| k.split('?').next().unwrap_or(k)).filter(|k| k.starts_with("avatars/"))
}

pub async fn put(http: &reqwest::Client, cfg: &CosConfig, key: &str, content_type: &str, body: Vec<u8>) -> Result<String, String> {
    let path = format!("/{key}");
    let r = http
        .put(format!("https://{}{path}", cfg.host()))
        .header("Authorization", authorization(cfg, "put", &path, now().saturating_sub(60), 600))
        .header("Content-Type", content_type)
        .body(body)
        .send()
        .await
        .map_err(|e| format!("COS: {e}"))?;
    if !r.status().is_success() {
        return Err(format!("COS answered {}", r.status()));
    }
    Ok(public_url(cfg, key))
}

pub async fn delete(http: &reqwest::Client, cfg: &CosConfig, key: &str) {
    let path = format!("/{key}");
    let sent = http
        .delete(format!("https://{}{path}", cfg.host()))
        .header("Authorization", authorization(cfg, "delete", &path, now().saturating_sub(60), 600))
        .send()
        .await;
    if let Err(e) = sent {
        tracing::warn!("COS delete {key}: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> CosConfig {
        CosConfig { bucket: "pics-125".into(), region: "ap-guangzhou".into(), secret_id: "AKID".into(), secret_key: "secret".into(), base_url: "https://cdn.example.com".into() }
    }

    #[test]
    fn the_signature_names_the_key_time_and_signed_headers() {
        let a = authorization(&cfg(), "PUT", "/avatars/1/a.jpg", 1000, 600);
        assert!(a.starts_with("q-sign-algorithm=sha1&q-ak=AKID&q-sign-time=1000;1600&q-key-time=1000;1600&q-header-list=host&q-url-param-list=&q-signature="));
        let signature = a.rsplit('=').next().unwrap();
        assert_eq!(signature.len(), 40);
        assert!(signature.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()));
        // another path or method is another signature
        assert_ne!(a, authorization(&cfg(), "DELETE", "/avatars/1/a.jpg", 1000, 600));
        assert_ne!(a, authorization(&cfg(), "PUT", "/avatars/2/a.jpg", 1000, 600));
        // HMAC-SHA1 test vector (RFC 2202, case 2)
        assert_eq!(hmac_hex(b"Jefe", b"what do ya want for nothing?"), "effcdf6ae5eb2fa2d27416d5f184df9c259a7c79");
    }

    #[test]
    fn only_our_own_pictures_have_a_key() {
        let c = cfg();
        assert_eq!(key_of(&c, "https://cdn.example.com/avatars/7/1.jpg?v=2"), Some("avatars/7/1.jpg"));
        assert_eq!(key_of(&c, "https://cdn.example.com/other/1.jpg"), None);
        assert_eq!(key_of(&c, "https://avatars.githubusercontent.com/u/1"), None);
    }
}
