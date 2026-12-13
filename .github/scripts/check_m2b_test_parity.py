"""Compare actual Surefire test invocations with the migrated jux test report."""

import json
import pathlib
import sys
from xml.etree import ElementTree


def was_invoked(case):
    skipped = case.find("skipped")
    return skipped is None or skipped.get("type") in {
        "org.opentest4j.TestAbortedException",
        "org.junit.AssumptionViolatedException",
        "org.junit.internal.AssumptionViolatedException",
    }


def main():
    root, report = map(pathlib.Path, sys.argv[1:])
    discovered = executed = 0
    for path in root.glob("**/target/surefire-reports/TEST-*.xml"):
        for case in ElementTree.parse(path).getroot().iterfind("testcase"):
            discovered += 1
            executed += was_invoked(case)
    actual = json.loads(report.read_text(encoding="utf-8"))
    if executed == 0:
        sys.exit("Maven baseline did not execute any tests")
    if (discovered, executed) != (actual["discovered_tests"], actual["executed_invocations"]):
        sys.exit(
            f"Maven discovered {discovered}, ran {executed}; "
            f"jux discovered {actual['discovered_tests']}, ran {actual['executed_invocations']}"
        )
    print(f"Both tools discovered {discovered} tests and ran {executed} invocations")


if __name__ == "__main__":
    main()
