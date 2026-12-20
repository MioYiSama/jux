import functools
import hashlib
import http.server
import io
import json
import os
import platform
import shutil
import subprocess
import sys
import tarfile
import tempfile
import threading
import unittest
from pathlib import Path

SCRIPT_DIR = Path(__file__).resolve().parent
REPO_ROOT = SCRIPT_DIR.parents[1]
sys.path.insert(0, str(SCRIPT_DIR))

import render_pkg_manifests as renderer  # noqa: E402

RENDER_SCRIPT = SCRIPT_DIR / "render_pkg_manifests.py"
INSTALL_SCRIPT = REPO_ROOT / "scripts" / "install.sh"
VERSION = "1.2.3"

TARGETS = {
    "macos_arm64": "aarch64-apple-darwin.tar.gz",
    "macos_x86_64": "x86_64-apple-darwin.tar.gz",
    "linux_arm64": "aarch64-unknown-linux-gnu.tar.gz",
    "linux_x86_64": "x86_64-unknown-linux-gnu.tar.gz",
    "windows_arm64": "aarch64-pc-windows-msvc.zip",
    "windows_x86_64": "x86_64-pc-windows-msvc.zip",
}


def sample_hashes(version=VERSION):
    hashes = {}
    for target in TARGETS.values():
        name = f"jux-{version}-{target}"
        hashes[name] = hashlib.sha256(name.encode("utf-8")).hexdigest()
    return hashes


def write_sums(path, hashes):
    lines = [f"{digest}  {name}\n" for name, digest in sorted(hashes.items())]
    path.write_text("".join(lines), encoding="utf-8")


class RenderPkgManifestsTest(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)

    def test_parse_sha256sums_accepts_standard_formats_and_comments(self):
        sums_file = self.root / "SHA256SUMS.txt"
        digest = "a" * 64
        sums_file.write_text(
            f"# generated\n\n{digest}  *jux-{VERSION}-{TARGETS['linux_x86_64']}\n",
            encoding="utf-8",
        )
        parsed = renderer.parse_sha256sums(sums_file)
        self.assertEqual(
            parsed,
            {f"jux-{VERSION}-{TARGETS['linux_x86_64']}": digest},
        )

    def test_render_replaces_urls_hashes_and_keeps_scoop_json_valid(self):
        hashes = sample_hashes()
        rendered = renderer.render_manifests(VERSION, hashes)
        formula = rendered["jux.rb"]
        manifest_text = rendered["jux.json"]

        self.assertNotIn("@@", formula)
        self.assertNotIn("@@", manifest_text)
        for placeholder in (
            "@@VERSION@@",
            *renderer._PLACEHOLDERS,
        ):
            self.assertNotIn(placeholder, formula + manifest_text)

        for target in TARGETS.values():
            if not target.endswith(".tar.gz"):
                continue
            archive = f"jux-{VERSION}-{target}"
            url = f"https://github.com/MioYiSama/jux/releases/download/v{VERSION}/{archive}"
            self.assertIn(url, formula)
            self.assertIn(hashes[archive], formula)

        manifest = json.loads(manifest_text)
        self.assertEqual(manifest["version"], VERSION)
        self.assertEqual(manifest["bin"], "jux.exe")
        for scoop_arch, target in (
            ("64bit", TARGETS["windows_x86_64"]),
            ("arm64", TARGETS["windows_arm64"]),
        ):
            archive = f"jux-{VERSION}-{target}"
            self.assertEqual(
                manifest["architecture"][scoop_arch]["url"],
                f"https://github.com/MioYiSama/jux/releases/download/v{VERSION}/{archive}",
            )
            self.assertEqual(manifest["architecture"][scoop_arch]["hash"], hashes[archive])

    def test_render_normalizes_leading_v_version(self):
        hashes = sample_hashes()
        rendered = renderer.render_manifests(f"v{VERSION}", hashes)
        self.assertIn(f"/download/v{VERSION}/", rendered["jux.rb"])
        self.assertNotIn(f"/download/vv{VERSION}/", rendered["jux.rb"])
        manifest = json.loads(rendered["jux.json"])
        self.assertEqual(manifest["version"], VERSION)

    def test_cli_renders_files_into_output_directory(self):
        hashes = sample_hashes()
        sums_file = self.root / "SHA256SUMS.txt"
        write_sums(sums_file, hashes)
        output = self.root / "assets"
        result = subprocess.run(
            [
                sys.executable,
                "-B",
                str(RENDER_SCRIPT),
                "--version",
                VERSION,
                "--sums",
                str(sums_file),
                "--output",
                str(output),
            ],
            capture_output=True,
            text=True,
        )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertTrue((output / "jux.rb").is_file())
        self.assertTrue((output / "jux.json").is_file())
        formula = (output / "jux.rb").read_text(encoding="utf-8")
        manifest = json.loads((output / "jux.json").read_text(encoding="utf-8"))
        self.assertIn(
            f"https://github.com/MioYiSama/jux/releases/download/v{VERSION}/"
            f"jux-{VERSION}-{TARGETS['linux_arm64']}",
            formula,
        )
        self.assertEqual(
            manifest["architecture"]["arm64"]["hash"],
            hashes[f"jux-{VERSION}-{TARGETS['windows_arm64']}"],
        )

    def test_missing_archive_hash_fails_render_and_cli(self):
        hashes = sample_hashes()
        missing = f"jux-{VERSION}-{TARGETS['windows_arm64']}"
        del hashes[missing]
        with self.assertRaises(ValueError) as raised:
            renderer.render_manifests(VERSION, hashes)
        self.assertIn(missing, str(raised.exception))

        sums_file = self.root / "SHA256SUMS.txt"
        write_sums(sums_file, hashes)
        result = subprocess.run(
            [
                sys.executable,
                "-B",
                str(RENDER_SCRIPT),
                "--version",
                VERSION,
                "--sums",
                str(sums_file),
                "--output",
                str(self.root / "assets"),
            ],
            capture_output=True,
            text=True,
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn(missing, result.stdout + result.stderr)
        self.assertFalse((self.root / "assets" / "jux.rb").exists())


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


@unittest.skipIf(os.name == "nt", "scripts/install.sh targets Unix")
@unittest.skipUnless(
    shutil.which("sh") and (shutil.which("curl") or shutil.which("wget")),
    "requires sh and curl or wget",
)
class InstallScriptTest(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.target = host_release_target()
        self.serve_root = self.root / "releases"
        self.serve_root.mkdir()
        self.write_release(self.serve_root / "download" / "v1.2.3", "1.2.3")
        self.write_release(self.serve_root / "latest" / "download", "2.0.0")
        self.write_release(self.serve_root / "download" / "v9.9.9", "9.9.9", corrupt=True)

        handler = functools.partial(QuietHandler, directory=str(self.serve_root))
        self.server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler)
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()
        self.addCleanup(self.thread.join, 5)
        self.addCleanup(self.server.server_close)
        self.addCleanup(self.server.shutdown)
        self.base_url = f"http://127.0.0.1:{self.server.server_port}"

    def write_release(self, directory, version, corrupt=False):
        directory.mkdir(parents=True, exist_ok=True)
        asset = f"jux-{version}-{self.target}.tar.gz"
        archive = directory / asset
        payload = f"#!/bin/sh\necho 'jux {version}'\n".encode("utf-8")
        with tarfile.open(archive, "w:gz") as archive_file:
            binary = tarfile.TarInfo("jux")
            binary.size = len(payload)
            binary.mode = 0o755
            binary.mtime = 0
            archive_file.addfile(binary, io.BytesIO(payload))
            readme_data = b"# jux\n"
            readme = tarfile.TarInfo("README.md")
            readme.size = len(readme_data)
            readme.mode = 0o644
            readme.mtime = 0
            archive_file.addfile(readme, io.BytesIO(readme_data))

        actual = hashlib.sha256(archive.read_bytes()).hexdigest()
        recorded = "0" * 64 if corrupt else actual
        (directory / f"{asset}.sha256").write_text(
            f"{recorded}  {asset}\n", encoding="utf-8"
        )
        decoy_target = (
            "aarch64-apple-darwin"
            if self.target != "aarch64-apple-darwin"
            else "x86_64-unknown-linux-gnu"
        )
        sums_lines = [
            f"{'f' * 64}  jux-{version}-{decoy_target}.tar.gz",
            f"{recorded}  {asset}",
        ]
        (directory / "SHA256SUMS.txt").write_text(
            "\n".join(sums_lines) + "\n", encoding="utf-8"
        )

    def run_installer(self, version, install_dir, base_url=None):
        env = os.environ.copy()
        env.update(
            {
                "JUX_VERSION": version,
                "JUX_INSTALL_DIR": str(install_dir),
                "JUX_DOWNLOAD_BASE_URL": self.base_url if base_url is None else base_url,
                "NO_PROXY": "127.0.0.1,localhost",
                "no_proxy": "127.0.0.1,localhost",
            }
        )
        return subprocess.run(
            ["sh", str(INSTALL_SCRIPT)],
            env=env,
            capture_output=True,
            text=True,
            timeout=60,
        )

    def test_versioned_install(self):
        install_dir = self.root / "bin"
        result = self.run_installer("1.2.3", install_dir, base_url=self.base_url + "/")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        binary = install_dir / "jux"
        self.assertTrue(binary.is_file())
        self.assertTrue(os.access(binary, os.X_OK))
        output = subprocess.check_output([str(binary)], text=True)
        self.assertEqual(output.strip(), "jux 1.2.3")
        self.assertIn(str(install_dir), result.stdout)
        self.assertIn("jux jdk setup-proxies", result.stdout)
        self.assertEqual(sorted(p.name for p in install_dir.iterdir()), ["jux"])

    def test_latest_install_resolves_asset_from_sums(self):
        install_dir = self.root / "bin with space"
        result = self.run_installer("latest", install_dir)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        binary = install_dir / "jux"
        self.assertTrue(binary.is_file())
        output = subprocess.check_output([str(binary)], text=True)
        self.assertEqual(output.strip(), "jux 2.0.0")
        self.assertEqual(sorted(p.name for p in install_dir.iterdir()), ["jux"])

    def test_checksum_mismatch_rejects_install_and_preserves_existing(self):
        install_dir = self.root / "bin"
        install_dir.mkdir()
        existing = install_dir / "jux"
        existing.write_text("old binary", encoding="utf-8")
        existing.chmod(0o755)
        result = self.run_installer("9.9.9", install_dir)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("checksum mismatch", (result.stdout + result.stderr).lower())
        self.assertEqual(existing.read_text(encoding="utf-8"), "old binary")
        self.assertEqual(sorted(p.name for p in install_dir.iterdir()), ["jux"])

    def test_missing_latest_stable_release_reports_download_failure(self):
        (self.serve_root / "latest" / "download" / "SHA256SUMS.txt").unlink()
        install_dir = self.root / "bin"
        result = self.run_installer("latest", install_dir)
        output = result.stdout + result.stderr
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("failed to download", output)
        self.assertIn("no stable GitHub release found", output)
        self.assertNotIn("awk:", output)
        self.assertEqual(sorted(p.name for p in install_dir.iterdir()), [])

    def test_missing_versioned_asset_reports_download_failure(self):
        install_dir = self.root / "bin"
        result = self.run_installer("7.7.7", install_dir)
        output = result.stdout + result.stderr
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("failed to download", output)
        self.assertNotIn("awk:", output)
        self.assertEqual(sorted(p.name for p in install_dir.iterdir()), [])


if __name__ == "__main__":
    unittest.main()
