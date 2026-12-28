//! The permission fence of the `cli` tool, on an isolated registry.
use v9_core::cli::{dispatch, dispatch_agent};
fn v(a: &[&str]) -> Vec<String> {
    a.iter().map(|s| s.to_string()).collect()
}
#[test]
fn agent_changes_need_the_users_approval() {
    let dir = std::env::temp_dir().join(format!("v9-fence-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::env::set_var("V9_CLI_CONFIG", dir.join("cli.json"));
    // a stand-in for dws that only echoes
    let script = dir.join("dws");
    std::fs::write(&script, "#!/bin/sh\necho ran \"$@\"\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    dispatch(&v(&["register", "dingtalk", script.to_str().unwrap()])).unwrap();
    // reading is free
    assert!(dispatch_agent(&v(&["run", "dingtalk", "chat", "+at-me"])).unwrap().contains("ran"));
    // the user's own decisions are not the agent's
    for c in ["register", "approve", "authorize", "remove", "enable"] {
        assert!(dispatch_agent(&v(&[c, "x", "y"])).is_err(), "{c}");
    }
    // a change is refused and leaves a request
    let send = v(&["run", "dingtalk", "chat", "+broadcast", "--text", "hi"]);
    let e = dispatch_agent(&send).unwrap_err().to_string();
    assert!(e.contains("Authorization required"), "{e}");
    assert!(dispatch_agent(&send).unwrap_err().to_string().contains("Still waiting"));
    // not yet approved: other arguments are other commands
    assert!(dispatch_agent(&v(&["run", "dingtalk", "chat", "+broadcast", "--text", "other"])).is_err());
    dispatch(&v(&["approve", "1"])).unwrap();
    // an approval is for that command, once
    assert!(dispatch_agent(&v(&["run", "dingtalk", "chat", "+broadcast", "--text", "different"])).is_err());
    assert!(dispatch_agent(&send).unwrap().contains("ran"));
    assert!(dispatch_agent(&send).is_err());
    // denied stays denied
    let id = serde_json::from_str::<serde_json::Value>(&dispatch(&v(&["list"])).unwrap()).unwrap()["approvals"].as_array().unwrap().iter().find(|a| a["status"] == "pending" && a["args"].to_string().contains("different")).unwrap()["id"].as_u64().unwrap();
    dispatch(&v(&["deny", &id.to_string()])).unwrap();
    assert!(dispatch_agent(&v(&["run", "dingtalk", "chat", "+broadcast", "--text", "different"])).unwrap_err().to_string().contains("denied"));
    // an unattended task that changes things is blocked until the user authorizes it
    dispatch(&v(&["schedule", "t", "dingtalk", "60", "chat", "+broadcast", "--text", "x"])).unwrap();
    let mut value: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.join("cli.json")).unwrap()).unwrap();
    value["tasks"]["t"]["next"] = 0.into();
    std::fs::write(dir.join("cli.json"), serde_json::to_vec(&value).unwrap()).unwrap();
    assert!(dispatch(&v(&["tick"])).unwrap().contains("blocked"));
    dispatch(&v(&["authorize", "t"])).unwrap();
    let mut value: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.join("cli.json")).unwrap()).unwrap();
    value["tasks"]["t"]["next"] = 0.into();
    std::fs::write(dir.join("cli.json"), serde_json::to_vec(&value).unwrap()).unwrap();
    assert!(dispatch(&v(&["tick"])).unwrap().contains("exit 0"));
}
