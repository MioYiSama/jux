import functools
import http.server
import os
import platform
import shutil
import subprocess
import sys
import tempfile
import threading
import unittest
from pathlib import Path

SCRIPT_DIR = Path(__file__).resolve().parent
REPO_ROOT = SCRIPT_DIR.parents[1]
INSTALL_SH = REPO_ROOT / "scripts" / "install.sh"
INSTALL_PS1 = REPO_ROOT / "scripts" / "install.ps1"


def host_release_target():
    machine = platform.machine().lower()
    if machine in ("x86_64", "amd64"):
        arch = "x86_64"
    elif machine in ("aarch64", "arm64"):
        arch = "aarch64"
    else:
        raise unittest.SkipTest(f"unsupported host architecture: {machine}")
    if sys.platform.startswith("linux"):
        return f"{arch}-unknown-linux-gnu"
    if sys.platform == "darwin":
        return f"{arch}-apple-darwin"
    raise unittest.SkipTest(f"unsupported host platform: {sys.platform}")


class QuietHandler(http.server.SimpleHTTPRequestHandler):
    def log_message(self, format, *args):
        pass


class InstallerTestServer:
    def __init__(self, testcase, root):
        self.root = root
        self.serve_root = root / "releases"
        self.serve_root.mkdir()
        (self.serve_root / "latest" / "download").mkdir(parents=True)
        handler = functools.partial(QuietHandler, directory=str(self.serve_root))
        self.server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler)
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()
        testcase.addCleanup(self.thread.join, 5)
        testcase.addCleanup(self.server.server_close)
        testcase.addCleanup(self.server.shutdown)
        self.base_url = f"http://127.0.0.1:{self.server.server_port}"

    def write_latest_sums(self, lines):
        (self.serve_root / "latest" / "download" / "SHA256SUMS.txt").write_text(
            "".join(lines), encoding="utf-8"
        )


def malicious_assets(target, extension):
    return [
        f"jux-a/../../escaped-{target}.{extension}",
        f"jux-a\\..\\..\\escaped-{target}.{extension}",
        f"jux-../escaped-{target}.{extension}",
        f"jux-1..2-{target}.{extension}",
        f"jux-.hidden-{target}.{extension}",
        f"jux--dash-{target}.{extension}",
    ]


@unittest.skipIf(os.name == "nt", "scripts/install.sh targets Unix")
@unittest.skipUnless(
    shutil.which("sh") and (shutil.which("curl") or shutil.which("wget")),
    "requires sh and curl or wget",
)
class UnixInstallerNameValidationTest(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.server = InstallerTestServer(self, self.root)
        self.target = host_release_target()

    def run_installer(self, install_dir):
        env = os.environ.copy()
        env.update(
            {
                "JUX_VERSION": "latest",
                "JUX_INSTALL_DIR": str(install_dir),
                "JUX_DOWNLOAD_BASE_URL": self.server.base_url,
                "NO_PROXY": "127.0.0.1,localhost",
                "no_proxy": "127.0.0.1,localhost",
            }
        )
        return subprocess.run(
            ["sh", str(INSTALL_SH)],
            env=env,
            capture_output=True,
            text=True,
            timeout=60,
        )

    def test_malicious_asset_names_are_rejected_before_download(self):
        for index, asset in enumerate(malicious_assets(self.target, "tar.gz")):
            with self.subTest(asset=asset):
                self.server.write_latest_sums([f"{'0' * 64}  {asset}\n"])
                install_dir = self.root / f"bin-{index}"
                install_dir.mkdir()
                sentinel_name = f"escaped-{self.target}.tar.gz"
                sentinel = install_dir / sentinel_name
                sentinel.write_text("keep me", encoding="utf-8")

                result = self.run_installer(install_dir)
                output = result.stdout + result.stderr
                self.assertNotEqual(result.returncode, 0, output)
                self.assertIn("invalid archive name", output)
                self.assertTrue(sentinel.is_file(), "installer removed a file outside its stage")
                self.assertEqual(sentinel.read_text(encoding="utf-8"), "keep me")
                self.assertEqual(sorted(p.name for p in install_dir.iterdir()), [sentinel_name])


@unittest.skipUnless(shutil.which("pwsh"), "requires pwsh")
class PowerShellInstallerNameValidationTest(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.server = InstallerTestServer(self, self.root)
        self.target = "x86_64-pc-windows-msvc"

    def run_installer(self, install_dir):
        env = os.environ.copy()
        env.update(
            {
                "PROCESSOR_ARCHITECTURE": "AMD64",
                "JUX_VERSION": "latest",
                "JUX_INSTALL_DIR": str(install_dir),
                "JUX_DOWNLOAD_BASE_URL": self.server.base_url,
                "NO_PROXY": "127.0.0.1,localhost",
                "no_proxy": "127.0.0.1,localhost",
            }
        )
        return subprocess.run(
            ["pwsh", "-NoProfile", "-NonInteractive", "-File", str(INSTALL_PS1)],
            env=env,
            capture_output=True,
            text=True,
            timeout=60,
        )

    def test_malicious_asset_names_are_rejected_before_download(self):
        for index, asset in enumerate(malicious_assets(self.target, "zip")):
            with self.subTest(asset=asset):
                self.server.write_latest_sums([f"{'0' * 64}  {asset}\n"])
                install_dir = self.root / f"bin-{index}"
                install_dir.mkdir()
                sentinel_name = f"escaped-{self.target}.zip"
                sentinel = install_dir / sentinel_name
                sentinel.write_text("keep me", encoding="utf-8")

                result = self.run_installer(install_dir)
                output = result.stdout + result.stderr
                self.assertNotEqual(result.returncode, 0, output)
                self.assertIn("Invalid release asset name", output)
                self.assertTrue(sentinel.is_file(), "installer removed a file outside its temp directory")
                self.assertEqual(sorted(p.name for p in install_dir.iterdir()), [sentinel_name])


if __name__ == "__main__":
    unittest.main()
