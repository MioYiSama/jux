import re
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPT_DIR = Path(__file__).resolve().parent
REPO_ROOT = SCRIPT_DIR.parents[1]
sys.path.insert(0, str(SCRIPT_DIR))

import check_release_version as release_version  # noqa: E402

RELEASE_WORKFLOW = REPO_ROOT / ".github" / "workflows" / "release.yml"
CHECK_SCRIPT = SCRIPT_DIR / "check_release_version.py"


def job_block(workflow_text, job_name):
    lines = workflow_text.splitlines()
    header = f"  {job_name}:"
    start = lines.index(header)
    end = len(lines)
    for index in range(start + 1, len(lines)):
        line = lines[index]
        if line and not line.startswith("    "):
            end = index
            break
    return "\n".join(lines[start:end])


class ReleaseVersionTest(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.cargo_toml = self.root / "Cargo.toml"
        self.cargo_toml.write_text(
            '[workspace]\nmembers = ["crates/jux_cli"]\n\n'
            '[workspace.package]\nversion = "1.2.3"\nedition = "2024"\n',
            encoding="utf-8",
        )

    def test_tag_version_mismatch_is_rejected(self):
        with self.assertRaises(release_version.ReleaseVersionError) as raised:
            release_version.resolve_release_version("1.2.3", "push", "tag", "v9.9.9")
        message = str(raised.exception)
        self.assertIn("v9.9.9", message)
        self.assertIn("9.9.9", message)
        self.assertIn("1.2.3", message)

    def test_matching_tag_version_is_accepted(self):
        self.assertEqual(
            release_version.resolve_release_version("1.2.3", "push", "tag", "v1.2.3"),
            ("1.2.3", "v1.2.3"),
        )

    def test_dispatch_uses_cargo_version_and_ignores_ref_name(self):
        self.assertEqual(
            release_version.resolve_release_version(
                "1.2.3", "workflow_dispatch", "branch", "main"
            ),
            ("1.2.3", "v1.2.3"),
        )

    def test_dispatch_on_tag_still_validates_version(self):
        with self.assertRaises(release_version.ReleaseVersionError):
            release_version.resolve_release_version(
                "1.2.3", "workflow_dispatch", "tag", "v9.9.9"
            )

    def test_tag_without_v_prefix_is_rejected(self):
        with self.assertRaises(release_version.ReleaseVersionError):
            release_version.resolve_release_version("1.2.3", "push", "tag", "1.2.3")

    def test_cli_mismatch_fails_without_writing_outputs(self):
        output_file = self.root / "github-output"
        result = subprocess.run(
            [
                sys.executable,
                "-B",
                str(CHECK_SCRIPT),
                "--cargo-toml",
                str(self.cargo_toml),
                "--event-name",
                "push",
                "--ref-type",
                "tag",
                "--ref-name",
                "v9.9.9",
                "--github-output",
                str(output_file),
            ],
            capture_output=True,
            text=True,
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("does not match", result.stderr)
        self.assertFalse(output_file.exists())

    def test_cli_matching_tag_writes_outputs(self):
        output_file = self.root / "github-output"
        result = subprocess.run(
            [
                sys.executable,
                "-B",
                str(CHECK_SCRIPT),
                "--cargo-toml",
                str(self.cargo_toml),
                "--event-name",
                "workflow_dispatch",
                "--ref-type",
                "branch",
                "--ref-name",
                "main",
                "--github-output",
                str(output_file),
            ],
            capture_output=True,
            text=True,
        )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(
            output_file.read_text(encoding="utf-8").splitlines(),
            ["version=1.2.3", "tag=v1.2.3"],
        )


class ReleaseWorkflowTest(unittest.TestCase):
    def setUp(self):
        self.workflow = RELEASE_WORKFLOW.read_text(encoding="utf-8")

    def test_top_level_permissions_are_read_only(self):
        top_level = self.workflow.split("\njobs:", 1)[0]
        self.assertIn("permissions:\n  contents: read", top_level)
        self.assertNotIn("contents: write", top_level)

    def test_only_release_job_has_contents_write(self):
        release = job_block(self.workflow, "release")
        self.assertIn("permissions:\n      contents: write", release)
        self.assertIn("contents: write", release)
        for job in ("prepare", "build"):
            block = job_block(self.workflow, job)
            self.assertNotIn("contents: write", block, f"{job} job must not have write permission")

    def test_action_uses_are_commit_pinned(self):
        refs = re.findall(r"(?m)^\s*-?\s*uses:\s*([^\s#]+)", self.workflow)
        self.assertTrue(refs)
        for ref in refs:
            self.assertRegex(ref, r"@[0-9a-f]{40}$", f"action is not pinned to a commit: {ref}")

    def test_prepare_step_uses_shared_version_validator(self):
        prepare = job_block(self.workflow, "prepare")
        self.assertIn("check_release_version.py", prepare)
        self.assertNotIn("awk", prepare)


if __name__ == "__main__":
    unittest.main()
