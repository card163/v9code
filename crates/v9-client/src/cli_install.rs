//! One-click installation of the well-known CLIs into `~/.v9/cli-tools` (no administrator rights, nothing outside
//! that folder except what the package managers cache). Each install is a shell script run in the background; its
//! output is kept for the add page to show.
use crate::icons::Brand;
use std::{
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc,
};

pub fn tools_dir() -> Option<PathBuf> {
    dirs::home_dir().map(|h| h.join(".v9/cli-tools"))
}

/// What installs a CLI: the script, the program it leaves behind and a note shown to the user.
pub struct Recipe {
    pub script: String,
    pub bin: PathBuf,
    pub note: &'static str,
}

/// The recipe for `brand`, when it can be installed from here (not on Windows, and not for V8 or a custom CLI).
pub fn recipe(brand: Brand) -> Option<Recipe> {
    if !cfg!(unix) {
        return None;
    }
    let t = tools_dir()?;
    let q = |p: &Path| format!("\"{}\"", p.display());
    let npm = |package: &str, bin: &str, note| Recipe { script: format!("mkdir -p {t} && npm install --no-audit --no-fund --prefix {t} {package}", t = q(&t)), bin: t.join("node_modules/.bin").join(bin), note };
    match brand {
        Brand::DingTalk => Some(npm("dingtalk-workspace-cli", "dws", "Installs with npm (Node.js is needed).")),
        Brand::Feishu => Some(npm("@larksuite/cli", "lark-cli", "Installs with npm (Node.js is needed).")),
        Brand::Telegram => {
            let venv = t.join("tgctl-venv");
            Some(Recipe {
                script: format!("mkdir -p {t} && python3 -m venv {v} && {v}/bin/python -m pip install --upgrade tgctl", t = q(&t), v = q(&venv)),
                bin: venv.join("bin/tg"),
                note: "Installs tgctl into its own Python environment.",
            })
        }
        Brand::Xhs => {
            let venv = t.join("xhs-venv");
            let (v, py) = (q(&venv), q(&venv.join("bin/python")));
            // the fixed fork: upstream xhs-cli cannot read the pages with camoufox 0.5 and later
            let package = "git+https://github.com/card163/xhs-cli";
            Some(Recipe {
                script: format!(
                    "mkdir -p {t}\nif command -v uv >/dev/null 2>&1; then uv venv --python 3.12 {v} && uv pip install --python {py} {package}; else python3 -m venv {v} && {py} -m pip install --upgrade {package}; fi || exit 1\n\
                     echo 'Fetching the browser it drives (about 1.3 GB, only once)...'\n{py} -m camoufox fetch || echo 'The browser could not be fetched now; it is fetched on the first run.'",
                    t = q(&t)
                ),
                bin: venv.join("bin/xhs"),
                note: "Installs the fixed xhs-cli (card163/xhs-cli) and the browser it needs (about 1.3 GB).",
            })
        }
        _ => None,
    }
}

/// Where the program of `brand` is when it is installed: by the recipe above, or already on the PATH.
pub fn installed(brand: Brand) -> Option<PathBuf> {
    let r = recipe(brand);
    if let Some(r) = &r {
        if r.bin.is_file() {
            return Some(r.bin.clone());
        }
    }
    let name = match brand {
        Brand::DingTalk => "dws",
        Brand::Feishu => "lark-cli",
        Brand::Telegram => "tg",
        Brand::Xhs => "xhs",
        Brand::V8 => "v8ctl",
        _ => return None,
    };
    std::env::split_paths(&search_path()).map(|d| d.join(name)).chain(dirs::home_dir().map(|h| h.join(".local/bin").join(name))).find(|p| p.is_file())
}

/// The PATH for the install: a program started from the desktop has hardly any, so the usual places are added.
fn search_path() -> std::ffi::OsString {
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
    for d in ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin"] {
        dirs.push(d.into());
    }
    if let Some(h) = dirs::home_dir() {
        dirs.push(h.join(".local/bin"));
        dirs.push(h.join(".cargo/bin"));
    }
    std::env::join_paths(dirs).unwrap_or_default()
}

enum Event {
    Line(String),
    Exit(Option<i32>),
}

/// A running (or finished) installation.
pub struct Install {
    pub brand: Brand,
    pub log: Vec<String>,
    pub running: bool,
    /// The program that was installed, or why it was not.
    pub result: Option<Result<PathBuf, String>>,
    bin: PathBuf,
    rx: mpsc::Receiver<Event>,
}

const LOG_LINES: usize = 300;

impl Install {
    pub fn start(brand: Brand) -> Option<Install> {
        let r = recipe(brand)?;
        let (tx, rx) = mpsc::channel();
        let script = format!("exec 2>&1\n{}", r.script);
        let spawned = Command::new("sh").arg("-c").arg(script).env("PATH", search_path()).stdin(Stdio::null()).stdout(Stdio::piped()).spawn();
        match spawned {
            Ok(mut child) => {
                let out = child.stdout.take();
                std::thread::spawn(move || {
                    if let Some(out) = out {
                        // npm and pip redraw their progress with carriage returns: each piece is a line
                        for chunk in BufReader::new(out).split(b'\n').map_while(Result::ok) {
                            for line in String::from_utf8_lossy(&chunk).split('\r') {
                                if !line.trim().is_empty() {
                                    let _ = tx.send(Event::Line(line.trim_end().to_string()));
                                }
                            }
                        }
                    }
                    let _ = tx.send(Event::Exit(child.wait().ok().and_then(|s| s.code())));
                });
                Some(Install { brand, log: vec![], running: true, result: None, bin: r.bin, rx })
            }
            Err(e) => {
                let (_, rx) = mpsc::channel();
                Some(Install { brand, log: vec![], running: false, result: Some(Err(e.to_string())), bin: r.bin, rx })
            }
        }
    }

    pub fn poll(&mut self) {
        while let Ok(event) = self.rx.try_recv() {
            match event {
                Event::Line(l) => {
                    self.log.push(l);
                    if self.log.len() > LOG_LINES {
                        self.log.remove(0);
                    }
                }
                Event::Exit(code) => {
                    self.running = false;
                    self.result = Some(match code {
                        Some(0) if self.bin.is_file() => Ok(self.bin.clone()),
                        Some(0) => Err(format!("{} was not found after the install", self.bin.display())),
                        other => Err(format!("the install ended with {}", other.map(|c| format!("exit code {c}")).unwrap_or_else(|| "a signal".into()))),
                    });
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_known_clis_have_recipes_and_the_others_do_not() {
        if !cfg!(unix) {
            return;
        }
        for brand in [Brand::DingTalk, Brand::Feishu, Brand::Telegram, Brand::Xhs] {
            let r = recipe(brand).expect("recipe");
            assert!(r.bin.starts_with(tools_dir().unwrap()), "{:?}", r.bin);
            assert!(!r.script.is_empty());
        }
        assert!(recipe(Brand::V8).is_none() && recipe(Brand::Other).is_none());
        assert!(recipe(Brand::Xhs).unwrap().script.contains("card163/xhs-cli"));
    }

    #[test]
    fn a_failed_install_reports_the_exit_code_and_keeps_the_output() {
        let (tx, rx) = mpsc::channel();
        tx.send(Event::Line("boom".into())).unwrap();
        tx.send(Event::Exit(Some(3))).unwrap();
        let mut i = Install { brand: Brand::Xhs, log: vec![], running: true, result: None, bin: PathBuf::from("/nonexistent/xhs"), rx };
        i.poll();
        assert!(!i.running && i.log == ["boom"]);
        assert!(matches!(&i.result, Some(Err(e)) if e.contains("exit code 3")));
    }

    #[test]
    fn a_script_that_works_but_leaves_nothing_is_an_error() {
        let (tx, rx) = mpsc::channel();
        tx.send(Event::Exit(Some(0))).unwrap();
        let mut i = Install { brand: Brand::Xhs, log: vec![], running: true, result: None, bin: PathBuf::from("/nonexistent/xhs"), rx };
        i.poll();
        assert!(matches!(&i.result, Some(Err(e)) if e.contains("not found")));
    }
}
