#!/usr/bin/env python3
"""Run the semantic checker against an independently pinned Java corpus."""

import json
import os
import subprocess
import time


def validate(result, expected):
    if result.returncode not in (0, 1):
        raise ValueError(f'check failed ({result.returncode}): {result.stderr.decode(errors="replace")}')
    stderr = result.stderr.decode(errors='replace')
    if 'panicked at' in stderr or 'thread panicked' in stderr:
        raise ValueError(f'checker panicked: {stderr}')
    try:
        report = json.loads(result.stdout)
        summary = report['summary']
        checked = summary['checked_files']
        diagnostics = report['diagnostics']
    except (ValueError, KeyError, TypeError) as error:
        raise ValueError(f'invalid check report: {error}') from error
    if type(checked) is not int or checked != expected:
        raise ValueError(f'checked_files actual {checked!r}, expected {expected}')
    if not isinstance(diagnostics, list):
        raise ValueError('diagnostics must be an array')
    # An average of ten diagnostics per file is already far above normal project
    # output; reject cascades even when the process exits successfully.
    if len(diagnostics) > expected * 10:
        raise ValueError(f'diagnostic avalanche: {len(diagnostics)} diagnostics for {expected} files')
    return checked, len(diagnostics)


def main():
    started = time.monotonic()
    try:
        result = subprocess.run(
            ['target/release/jux', 'check', '--jdk', os.environ['JAVA_HOME'],
             '--format', 'json', os.environ['JUX_CORPUS_DIR']],
            capture_output=True, timeout=300, check=False,
        )
        checked, diagnostics = validate(result, int(os.environ['JUX_EXPECTED_FILES']))
    except (ValueError, subprocess.TimeoutExpired) as error:
        raise SystemExit(str(error)) from error
    elapsed = time.monotonic() - started
    print(f'Checked {checked} files in {elapsed:.2f}s; {diagnostics} diagnostics')


if __name__ == '__main__':
    main()
