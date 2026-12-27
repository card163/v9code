//! A fingerprint of this computer, made from an id the system keeps for the hardware (macOS: the platform UUID;
//! Windows: the machine GUID; Linux: the machine id), hashed with a name of this app so the id itself is not
//! sent anywhere. The platform knows the computer by it: reinstalling the app, or deleting its data, gives the
//! same fingerprint, so the computer is not taken for a new device.

use sha2::{Digest, Sha256};

#[allow(clippy::needless_return)]
fn system_id() -> Option<String> {
    #[cfg(target_os = "macos")]
    {
        let out = std::process::Command::new("/usr/sbin/ioreg").args(["-rd1", "-c", "IOPlatformExpertDevice"]).output().ok()?;
        let text = String::from_utf8_lossy(&out.stdout);
        let line = text.lines().find(|l| l.contains("IOPlatformUUID"))?;
        return line.split('"').nth(3).map(str::to_string);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let out = std::process::Command::new("reg").args(["query", r"HKLM\SOFTWARE\Microsoft\Cryptography", "/v", "MachineGuid"]).creation_flags(0x0800_0000).output().ok()?;
        let text = String::from_utf8_lossy(&out.stdout);
        return text.lines().find(|l| l.contains("MachineGuid"))?.split_whitespace().last().map(str::to_string);
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        ["/etc/machine-id", "/var/lib/dbus/machine-id"].iter().find_map(|p| std::fs::read_to_string(p).ok()).map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
    }
}

/// `v9-` and 40 hex digits (the platform takes 8 to 64 of `A-Za-z0-9._-`), or none when the system gives no id.
pub fn of_this_computer() -> Option<String> {
    from_id(&system_id()?)
}

pub fn from_id(id: &str) -> Option<String> {
    let id = id.trim();
    if id.len() < 8 {
        return None;
    }
    let digest = Sha256::digest(format!("v9code-device:{id}").as_bytes());
    Some(format!("v9-{}", digest.iter().take(20).map(|b| format!("{b:02x}")).collect::<String>()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_fingerprint_is_stable_valid_and_hides_the_id() {
        let a = from_id("564D1A2B-0000-1111-2222-333344445555").unwrap();
        assert_eq!(a, from_id("  564D1A2B-0000-1111-2222-333344445555\n").unwrap());
        assert_ne!(a, from_id("564D1A2B-0000-1111-2222-333344445556").unwrap());
        assert!(a.len() == 43 && a.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'));
        assert!(!a.contains("564D1A2B"));
        assert!(from_id("short").is_none());
    }

    #[test]
    fn this_computer_has_one_fingerprint() {
        // not every build machine has a system id; when it does, two reads agree
        assert_eq!(of_this_computer(), of_this_computer());
    }
}
