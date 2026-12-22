use std::{env, path::PathBuf, process::Command};

fn main() {
    if env::var("CARGO_CFG_TARGET_OS").unwrap() != "macos" {
        return;
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let arch = match env::var("CARGO_CFG_TARGET_ARCH").unwrap().as_str() {
        "aarch64" => "arm64",
        "x86_64" => "x86_64",
        other => panic!("Unsupported macOS architecture: {other}"),
    };
    let main = out.join("main.swift");
    let plugins = "src/runtime/plugins.swift";
    let browser = "src/runtime/webkit.swift";
    println!("cargo:rerun-if-changed={plugins}");
    println!("cargo:rerun-if-changed={browser}");
    println!("cargo:rerun-if-changed=build.rs");
    std::fs::copy(plugins, &main).unwrap();
    let helper = out.join("v9-helper");
    let status = Command::new("xcrun")
        .args([
            "--sdk",
            "macosx",
            "swiftc",
            "-O",
            "-target",
            &format!("{arch}-apple-macosx11.0"),
        ])
        .arg(main)
        .arg(browser)
        .arg("-o")
        .arg(&helper)
        .status()
        .expect("The macOS build requires Swift and the macOS SDK");
    assert!(status.success(), "Failed to build v9-helper");
    println!("cargo:rustc-env=V9_HELPER_BUILD={}", helper.display());
    // make-app.sh packages the companion from the same target/profile as the client.
    // OUT_DIR sits at a different depth under `build/` in newer Cargo: find the profile directory
    // (the parent of `build`) instead of counting levels.
    let profile = out.ancestors().find(|p| p.file_name().is_some_and(|n| n == "build")).and_then(|b| b.parent()).expect("OUT_DIR is not under a build directory");
    let dest = profile.join("v9-helper");
    let tmp = dest.with_extension(std::process::id().to_string());
    std::fs::copy(&helper, &tmp).unwrap();
    std::fs::rename(tmp, dest).unwrap();
}
