import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

VALIDATOR = Path(__file__).with_name("native_reports.py")
BASELINES = (
    ("guava", "f06690fa3e874f65515e8fd338a74d636e2c792f", 1377532,
     "com.google.common.base.StringsTest", "com.google.common.io.FilesCreateTempDirTest"),
    ("spring-framework", "502b31a7f2b9710571bf973249ccb90c413982d0", 23521,
     "org.springframework.beans.factory.DefaultListableBeanFactoryTests", "org.springframework.web.util.pattern.PathPatternTests"),
    ("commons-lang", "562de6e40e0742f471adefcf05bd4b273d995028", 78409,
     "org.apache.commons.lang3.StringUtilsTest", "org.apache.commons.lang3.time.DurationFormatUtilsTest"),
)


class NativeReportsTest(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.previous = self.root / "previous"
        self.previous.write_bytes(b"")

    def report(self, project, count, classes, *, header=None, skipped=False, failure=False):
        directory = (self.root / "module" / "build" / "test-results" / "test"
                     if project == "spring-framework" else
                     self.root / "module" / "target" / "surefire-reports")
        directory.mkdir(parents=True, exist_ok=True)
        path = directory / "TEST-example.xml"
        with path.open("w") as out:
            out.write(f'<testsuite tests="{count if header is None else header}" failures="0" errors="0" skipped="{count if skipped else 0}">')
            for cls in classes[:count]:
                out.write(f'<testcase classname="{cls}" name="named">')
                if skipped:
                    out.write('<skipped/>')
                if failure:
                    out.write('<failure/>')
                out.write('</testcase>')
            remainder = count - min(len(classes), count)
            case = '<testcase classname="other" name="case"><skipped/></testcase>' if skipped else '<testcase classname="other" name="case"/>'
            chunk = case * 10000
            for _ in range(remainder // 10000):
                out.write(chunk)
            out.write(case * (remainder % 10000))
            out.write('</testsuite>')
        return path

    def run_gate(self, project, sha, scope="full", classes=()):
        return subprocess.run(
            [sys.executable, "-B", str(VALIDATOR), project, scope, sha,
             str(self.root), str(self.previous), *classes],
            capture_output=True, text=True,
        )

    def assert_gate(self, result, success, text):
        self.assertEqual(result.returncode == 0, success, result.stdout + result.stderr)
        self.assertIn(text, result.stdout + result.stderr)

    def test_pinned_full_exact_minimum_and_one_short(self):
        for project, sha, minimum, first, second in BASELINES:
            with self.subTest(project=project, count="minimum"):
                self.report(project, minimum, (first, second))
                result = self.run_gate(project, sha)
                self.assert_gate(result, True, f"native_testcases_executed={minimum} full_minimum={minimum}")
            with self.subTest(project=project, count="short"):
                self.report(project, minimum - 1, (first, second), header=minimum + 100)
                self.assert_gate(self.run_gate(project, sha), False, f"expected >= {minimum}")

    def test_full_above_minimum_and_missing_class(self):
        project, sha, minimum, first, second = BASELINES[1]
        self.report(project, minimum + 1, (first, second))
        self.assert_gate(self.run_gate(project, sha), True, f"native_testcases_executed={minimum + 1}")
        self.report(project, minimum, (first,))
        self.assert_gate(self.run_gate(project, sha), False, second)

    def test_one_case_inflated_header_and_all_skipped(self):
        project, sha, minimum, first, second = BASELINES[1]
        self.report(project, 1, (first,), header=minimum)
        self.assert_gate(self.run_gate(project, sha), False, f"expected >= {minimum}")
        self.report(project, 2, (first, second), skipped=True)
        self.assert_gate(self.run_gate(project, sha), False, "non-skipped tests")

    def test_unknown_sha_and_smoke_contract(self):
        project, sha, _, first, second = BASELINES[1]
        self.report(project, 2, (first, second))
        self.assert_gate(self.run_gate(project, "0" * 40), False, "no full baseline")
        self.assert_gate(self.run_gate(project, "0" * 40, "smoke", (first, second)), True, "native_tests_executed=2")
        self.assert_gate(self.run_gate(project, sha, "smoke", (first, "missing.Class")), False, "missing.Class")
        self.report(project, 2, (first, second), skipped=True)
        self.assert_gate(self.run_gate(project, sha, "smoke", (first, second)), False, "non-skipped tests")

    def test_stale_symlink_empty_corrupt_and_failure(self):
        project, sha, _, first, second = BASELINES[1]
        path = self.report(project, 2, (first, second))
        self.previous.write_bytes(bytes(str(path), 'utf-8') + b'\0')
        self.assert_gate(self.run_gate(project, sha), False, "no native JUnit XML")
        self.previous.write_bytes(b'')
        path.unlink()
        path.symlink_to(self.previous)
        self.assert_gate(self.run_gate(project, sha), False, "not a regular non-symlink file")
        path.unlink()
        path.touch()
        self.assert_gate(self.run_gate(project, sha), False, "empty test report")
        path.write_text('<testsuite>')
        self.assert_gate(self.run_gate(project, sha), False, "failed to parse")
        self.report(project, 2, (first, second), failure=True)
        self.assert_gate(self.run_gate(project, sha, "smoke", (first, second)), False, "reported failures")


if __name__ == "__main__":
    unittest.main()
