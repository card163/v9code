"""Stage the offline Windows client for both Inno Setup and the portable ZIP."""
import hashlib
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import urllib.request
import zipfile

VERSION = "159.0.8154.112-1.1"
SHA256 = "0605aabc71e05a580023bc660d07ba2bbc704c2605f641d955e35d01d27d311f"
SOURCE = "https://github.com/ungoogled-software/ungoogled-chromium-windows"
URL = f"{SOURCE}/releases/download/{VERSION}/ungoogled-chromium_{VERSION}_windows_x64.zip"


def git_bash():
    """Git for Windows' bash: a plain `bash` on a Windows runner is WSL's (System32), which has no distribution."""
    if os.name == "nt":
        for var in ("ProgramFiles", "ProgramFiles(x86)"):
            base = os.environ.get(var)
            if base and (Path(base) / "Git" / "bin" / "bash.exe").exists():
                return str(Path(base) / "Git" / "bin" / "bash.exe")
    return "bash"


def vc_runtime():
    locator = Path(os.environ["ProgramFiles(x86)"]) / "Microsoft Visual Studio/Installer/vswhere.exe"
    vs = subprocess.check_output([locator, "-latest", "-products", "*", "-requires",
                                  "Microsoft.VisualStudio.Component.VC.Tools.x86.x64",
                                  "-property", "installationPath", "-utf8"], encoding="utf-8").strip()
    if not vs:
        raise RuntimeError("Visual Studio C++ build tools not found")
    dirs = (Path(vs) / "VC/Redist/MSVC").glob("*/x64/Microsoft.VC*.CRT")
    return max((d for d in dirs if (d / "vcruntime140.dll").is_file()),
               key=lambda d: tuple(map(int, d.parents[1].name.split("."))))


def stage(client, dest, archive, crt):
    with archive.open("rb") as stream:
        if hashlib.file_digest(stream, "sha256").hexdigest() != SHA256:
            raise ValueError("Windows Chromium archive SHA-256 mismatch")
    with tempfile.TemporaryDirectory(dir=dest.parent) as work:
        root = Path(work)
        with zipfile.ZipFile(archive) as z:
            z.extractall(root)
        chrome, = root.rglob("chrome.exe")
        browser = chrome.parent
        for required in ("chrome.dll", "icudtl.dat", "resources.pak", "locales/en-US.pak"):
            if not (browser / required).is_file():
                raise FileNotFoundError(required)
        dest.mkdir()
        shutil.copy2(client, dest / "v9-client.exe")
        shutil.copytree(browser, dest / "browser")
        (dest / "browser/V9-SOURCE.txt").write_text(
            f"ungoogled-chromium {VERSION}\n{SOURCE}/releases/tag/{VERSION}\n"
            f"SHA-256: {SHA256}\nThird-party notices: chrome://credits/\n", encoding="utf-8")
        for item in crt.glob("*.dll"):
            shutil.copy2(item, dest)
            if not (dest / "browser" / item.name).exists():
                shutil.copy2(item, dest / "browser")
        for name in ("vcruntime140.dll", "msvcp140.dll"):
            if not (dest / name).is_file():
                raise FileNotFoundError(name)


if __name__ == "__main__":
    client, dest = map(Path, sys.argv[1:])
    with tempfile.TemporaryDirectory() as cache:
        archive = Path(cache) / "chromium.zip"
        with urllib.request.urlopen(URL, timeout=120) as response, archive.open("wb") as output:
            shutil.copyfileobj(response, output)
        stage(client, dest, archive, vc_runtime())
    # Node and playwright-core; the browser is the Chromium in browser/
    subprocess.run([git_bash(), str(Path(__file__).with_name("bundle-playwright.sh")), str(dest / "playwright"), "--no-browser"], check=True)
