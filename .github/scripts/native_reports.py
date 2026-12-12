import argparse
import os
import sys
import xml.etree.ElementTree as ET

# Two successful formatted full runs per pinned revision; floors are 80% of
# the smaller observed non-skipped testcase count. Refresh on revision bumps.
FULL_BASELINES = {
    ("guava", "f06690fa3e874f65515e8fd338a74d636e2c792f"): (
        1377532, ("com.google.common.base.StringsTest", "com.google.common.io.FilesCreateTempDirTest"),
    ),
    ("spring-framework", "502b31a7f2b9710571bf973249ccb90c413982d0"): (
        23521, ("org.springframework.beans.factory.DefaultListableBeanFactoryTests", "org.springframework.web.util.pattern.PathPatternTests"),
    ),
    ("commons-lang", "562de6e40e0742f471adefcf05bd4b273d995028"): (
        78409, ("org.apache.commons.lang3.StringUtilsTest", "org.apache.commons.lang3.time.DurationFormatUtilsTest"),
    ),
}

parser = argparse.ArgumentParser(description="Verify fresh native JUnit reports")
parser.add_argument("project", choices=("guava", "spring-framework", "commons-lang"))
parser.add_argument("scope", choices=("smoke", "full"))
parser.add_argument("pinned_sha")
parser.add_argument("repo_dir")
parser.add_argument("preexisting_file")
parser.add_argument("smoke_classes", nargs="*")
args = parser.parse_args()
project, repo_dir, preexisting_file = args.project, args.repo_dir, args.preexisting_file
minimum = 0
if args.scope == "full":
    baseline = FULL_BASELINES.get((project, args.pinned_sha))
    if baseline is None:
        print(f"m1a-native-gate: ERROR: no full baseline for {project} at {args.pinned_sha}", file=sys.stderr)
        sys.exit(1)
    minimum, expected_classes = baseline
else:
    expected_classes = args.smoke_classes
missing_classes = set(expected_classes)

with open(preexisting_file, "rb") as fh:
    raw = fh.read()
preexisting = {
    os.fsdecode(entry) for entry in raw.split(b"\x00") if entry
}

report_paths = []
for current_root, dirnames, filenames in os.walk(repo_dir, followlinks=False):
    dirnames[:] = [d for d in dirnames if d != ".git"]
    norm_root = current_root.replace(os.sep, "/")
    for filename in filenames:
        if not (filename.startswith("TEST-") and filename.endswith(".xml")):
            continue
        if project in ("guava", "commons-lang"):
            matched = norm_root.endswith("/target/surefire-reports") or norm_root.endswith(
                "/target/failsafe-reports"
            )
        else:
            matched = "/build/test-results/" in f"{norm_root}/"
        if not matched:
            continue
        full_path = os.path.join(current_root, filename)
        if full_path in preexisting:
            continue
        if os.path.islink(full_path) or not os.path.isfile(full_path):
            print(
                f"m1a-native-gate: ERROR: report path is not a regular non-symlink file: {full_path}",
                file=sys.stderr,
            )
            sys.exit(1)
        report_paths.append(full_path)

report_paths.sort()
if not report_paths:
    print(
        f"m1a-native-gate: ERROR: no native JUnit XML test reports found for {project}",
        file=sys.stderr,
    )
    sys.exit(1)

empty_reports = [p for p in report_paths if os.path.getsize(p) == 0]
if empty_reports:
    print(
        f"m1a-native-gate: ERROR: found {len(empty_reports)} empty test report file(s), first: {os.path.relpath(empty_reports[0], repo_dir)}",
        file=sys.stderr,
    )
    sys.exit(1)

total_tests = 0
actual_executed_tests = 0
total_failures = 0
total_errors = 0
total_skipped = 0
failed_test_names = []
parse_errors = []

for path in report_paths:
    try:
        tree = ET.parse(path)
    except ET.ParseError as exc:
        parse_errors.append(f"{os.path.relpath(path, repo_dir)}: {exc}")
        continue
    root = tree.getroot()
    if root.tag == "testsuite":
        suites = [root]
    elif root.tag == "testsuites":
        suites = root.findall(".//testsuite")
    else:
        parse_errors.append(
            f"{os.path.relpath(path, repo_dir)}: unexpected XML root <{root.tag}>"
        )
        continue

    for suite in suites:
        total_tests += int(suite.attrib.get("tests", "0"))
        total_failures += int(suite.attrib.get("failures", "0"))
        total_errors += int(suite.attrib.get("errors", "0"))
        skipped_raw = suite.attrib.get(
            "skipped",
            suite.attrib.get("disabled", suite.attrib.get("ignored", "0")),
        )
        total_skipped += int(skipped_raw)
        for case in suite.findall("testcase"):
            if case.find("skipped") is None:
                actual_executed_tests += 1
                missing_classes.discard(case.get("classname"))
            if case.find("failure") is not None or case.find("error") is not None:
                cls = case.attrib.get("classname", "")
                name = case.attrib.get("name", "<unnamed>")
                failed_test_names.append(f"{cls}#{name}" if cls else name)

executed_tests = total_tests - total_skipped

print(f"m1a-native-gate: native_test_report_files={len(report_paths)}")
print(f"m1a-native-gate: native_tests_total={total_tests}")
print(f"m1a-native-gate: native_tests_executed={executed_tests}")
if args.scope == "full":
    print(f"m1a-native-gate: native_testcases_executed={actual_executed_tests} full_minimum={minimum}")
    print(f"m1a-native-gate: native_missing_classes={', '.join(sorted(missing_classes)) or '<none>'}")
print(f"m1a-native-gate: native_tests_skipped={total_skipped}")
print(f"m1a-native-gate: native_tests_failures={total_failures}")
print(f"m1a-native-gate: native_tests_errors={total_errors}")

if failed_test_names:
    print(f"m1a-native-gate: native_failed_tests_count={len(failed_test_names)}")
    for test_name in failed_test_names[:50]:
        print(f"m1a-native-gate: FAILED_TEST: {test_name}")
    if len(failed_test_names) > 50:
        print(
            f"m1a-native-gate: ... and {len(failed_test_names) - 50} more failing test(s)"
        )

if parse_errors:
    print(
        f"m1a-native-gate: ERROR: failed to parse {len(parse_errors)} test report(s): {parse_errors[0]}",
        file=sys.stderr,
    )
    sys.exit(1)

if executed_tests <= 0:
    print(
        f"m1a-native-gate: ERROR: native test suite executed {executed_tests} non-skipped tests (expected > 0)",
        file=sys.stderr,
    )
    sys.exit(1)

if args.scope == "full" and actual_executed_tests < minimum:
    print(
        f"m1a-native-gate: ERROR: native test suite executed {actual_executed_tests} testcases (expected >= {minimum})",
        file=sys.stderr,
    )
    sys.exit(1)

if missing_classes:
    print(
        f"m1a-native-gate: ERROR: no executed tests for {', '.join(sorted(missing_classes))}",
        file=sys.stderr,
    )
    sys.exit(1)

if total_failures > 0 or total_errors > 0 or failed_test_names:
    print(
        f"m1a-native-gate: ERROR: native tests reported failures={total_failures}, errors={total_errors}",
        file=sys.stderr,
    )
    sys.exit(1)
