//! Running `git` and `gh`.

use super::*;

/// Runs `prog` in `dir`; its output when it succeeds, else what it said on stderr.
pub(super) fn run(dir: &Path, prog: &str, args: &[&str]) -> Result<String, String> {
    let out = raw(dir, prog, args)?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        // git says some failures on stdout (a merge's CONFLICT lines) and the rest on stderr
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let said = String::from_utf8_lossy(&out.stdout).trim().to_string();
        Err(match (err.is_empty(), said.is_empty()) {
            (_, true) => err,
            (true, false) => said,
            (false, false) => format!("{said}\n{err}"),
        })
    }
}

pub(super) fn raw(dir: &Path, prog: &str, args: &[&str]) -> Result<std::process::Output, String> {
    // a GUI app starts with a short PATH: add where Homebrew and friends put git and gh
    #[cfg(not(windows))]
    let path = format!("{}:/opt/homebrew/bin:/usr/local/bin:/usr/bin", std::env::var("PATH").unwrap_or_default());
    #[cfg(windows)]
    let path = std::env::var("PATH").unwrap_or_default();
    let mut cmd = Command::new(prog);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x0800_0000); // CREATE_NO_WINDOW
    cmd.args(args).current_dir(dir).env("PATH", path).env("GIT_TERMINAL_PROMPT", "0").env("GIT_EDITOR", "true").env("LC_ALL", "C").stdin(Stdio::null()).output().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            format!("{prog} not found")
        } else {
            e.to_string()
        }
    })
}

pub(super) fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    run(dir, "git", args)
}
