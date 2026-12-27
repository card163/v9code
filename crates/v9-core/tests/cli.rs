//! End-to-end registry checks use an isolated config, never the user's registry.
use std::{fs, process::Command};
#[test]
fn plugin_and_task_lifecycle() {
    let dir = std::env::temp_dir().join(format!("v9-cli-test-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let config = dir.join("cli.json");
    let call = |args: &[&str], success: bool| {
        let out = Command::new(env!("CARGO_BIN_EXE_v9-cli"))
            .env("V9_CLI_CONFIG", &config)
            .args(args)
            .output()
            .unwrap();
        assert_eq!(
            out.status.success(),
            success,
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    call(&["register", "test", env!("CARGO_BIN_EXE_v9-cli")], true);
    call(&["register", "test", "missing"], false);
    call(&["run", "test", "help"], true);
    call(&["disable", "test"], true);
    call(&["run", "test", "help"], false);
    call(&["enable", "test"], true);
    call(&["schedule", "job", "test", "0"], false);
    call(&["schedule", "job", "test", "60", "help"], true);
    call(&["pause", "job"], true);
    call(&["resume", "job"], true);
    // an unknown program counts as changing things: the unattended task runs only once the user authorized it
    call(&["authorize", "job"], true);
    let mut value: serde_json::Value = serde_json::from_slice(&fs::read(&config).unwrap()).unwrap();
    value["tasks"]["job"]["next"] = 0.into();
    fs::write(&config, serde_json::to_vec(&value).unwrap()).unwrap();
    assert!(call(&["tick"], true).contains("exit 0"));
    let listed: serde_json::Value = serde_json::from_str(&call(&["list"], true)).unwrap();
    assert_eq!(listed["tasks"]["job"]["last_exit"], 0);
    call(&["remove", "test"], false);
    call(&["unschedule", "job"], true);
    call(&["remove", "test"], true);
    fs::remove_dir_all(dir).unwrap();
}
