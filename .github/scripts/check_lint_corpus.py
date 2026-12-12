#!/usr/bin/env python3
"""Check the real lint workload against the independently pinned corpus size."""

import json
import os
import subprocess
import time


def validate(report, expected):
    if not report['diagnostics']:
        raise ValueError('expected non-empty diagnostics in the pinned Java corpus')
    actual = report.get('summary', {}).get('checked_files')
    if type(actual) is not int or actual < 0 or actual != expected:
        raise ValueError(f'checked_files actual {actual!r}, expected {expected}')
    return actual


def check_result(lint, expected):
    if lint.returncode not in (0, 1) or lint.stderr:
        raise ValueError(f'lint failed ({lint.returncode}): {lint.stderr.decode(errors="replace")}')
    report = json.loads(lint.stdout)
    return validate(report, expected), report['summary']['total']


def main():
    start = time.monotonic()
    lint = subprocess.run(
        ['target/release/jux', 'lint', '--format', 'json', os.environ['JUX_CORPUS_DIR']],
        capture_output=True, timeout=90,
    )
    elapsed = time.monotonic() - start
    try:
        checked, total = check_result(lint, int(os.environ['JUX_EXPECTED_FILES']))
    except ValueError as error:
        raise SystemExit(str(error)) from error
    print(f'Linted {checked}-file corpus in {elapsed:.2f}s; {total} diagnostics')


if __name__ == '__main__':
    main()
