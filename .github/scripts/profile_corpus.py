#!/usr/bin/env python3
"""Profile jux fmt/lint/check and a headless LSP session on a Java corpus.

Runs each command with ``JUX_TRACE_CHROME`` pointed at a per-stage trace file,
summarizes the Chrome Trace events (top-10 categories by total/self time plus
workload and memory counters), records wall time and peak RSS for every stage,
and emits a reproducible JSON baseline report suitable for before/after diffs.

Examples:
    python3 .github/scripts/profile_corpus.py \\
        --jux target/release/jux \\
        --project /path/to/spring-framework \\
        --out report-spring.json

    # Generate a deterministic synthetic workspace (~100 lines per class) and profile it:
    python3 .github/scripts/profile_corpus.py \\
        --jux target/release/jux \\
        --synthetic-dir /tmp/jux-synthetic --synthetic-classes 6000 \\
        --out report-synthetic.json
"""

from __future__ import annotations

import argparse
import json
import os
import platform
import re
import resource
import select
import shutil
import subprocess
import sys
import tempfile
import time
from collections import defaultdict
from pathlib import Path
from typing import Any

TRACE_SCHEMA = 1
REPORT_SCHEMA = 1
MAX_TEXT_TAIL = 4096


def _number(value: Any) -> float | None:
    if isinstance(value, bool) or not isinstance(value, (int, float)):
        return None
    return float(value)


def parse_trace(path: Path) -> dict[str, Any]:
    """Summarize a Chrome Trace JSON document produced by ``jux_base::trace``."""
    if not path.is_file() or path.stat().st_size == 0:
        return {
            'trace': str(path),
            'events': 0,
            'categories': [],
            'workload': {},
            'memory': {},
        }
    try:
        data = json.loads(path.read_text(encoding='utf-8'))
    except (OSError, ValueError) as error:
        return {
            'trace': str(path),
            'events': 0,
            'categories': [],
            'workload': {},
            'memory': {},
            'error': f'invalid trace JSON: {error}',
        }
    events = data.get('traceEvents') if isinstance(data, dict) else None
    if not isinstance(events, list):
        return {
            'trace': str(path),
            'events': 0,
            'categories': [],
            'workload': {},
            'memory': {},
            'error': 'traceEvents must be an array',
        }

    complete: dict[Any, list[dict[str, Any]]] = defaultdict(list)
    counters: dict[str, dict[str, Any]] = {'workload': {}, 'memory': {}}
    for event in events:
        if not isinstance(event, dict):
            continue
        if event.get('ph') == 'X':
            ts = _number(event.get('ts'))
            dur = _number(event.get('dur'))
            if ts is None or dur is None or dur < 0:
                continue
            complete[event.get('tid', 0)].append({'event': event, 'ts': ts, 'dur': dur})
        elif event.get('ph') == 'C':
            args = event.get('args')
            if not isinstance(args, dict) or 'value' not in args:
                continue
            value = _number(args['value'])
            if value is None:
                continue
            category = str(event.get('cat', 'unknown'))
            name = str(event.get('name', 'unknown'))
            bucket = counters.setdefault(category, {})
            bucket[name] = value

    totals: dict[str, dict[str, float]] = defaultdict(
        lambda: {'count': 0.0, 'total_us': 0.0, 'self_us': 0.0}
    )

    def record(category: str, total_us: float, self_us: float) -> None:
        entry = totals[category]
        entry['count'] += 1
        entry['total_us'] += max(total_us, 0.0)
        entry['self_us'] += max(self_us, 0.0)

    for tid_events in complete.values():
        # Outer spans start earlier; equal-start spans sort wider first so they nest.
        tid_events.sort(key=lambda item: (item['ts'], -item['dur']))
        stack: list[dict[str, Any]] = []
        for item in tid_events:
            start = item['ts']
            while stack and start >= stack[-1]['end']:
                finished = stack.pop()
                self_us = max(finished['dur'] - finished['child_us'], 0.0)
                record(
                    str(finished['event'].get('cat', 'unknown')),
                    finished['dur'],
                    self_us,
                )
                if stack:
                    stack[-1]['child_us'] += finished['dur']
            stack.append({'event': item['event'], 'ts': start, 'dur': item['dur'], 'end': start + item['dur'], 'child_us': 0.0})
        while stack:
            finished = stack.pop()
            self_us = max(finished['dur'] - finished['child_us'], 0.0)
            record(str(finished['event'].get('cat', 'unknown')), finished['dur'], self_us)
            if stack:
                stack[-1]['child_us'] += finished['dur']

    categories = [
        {
            'category': category,
            'count': int(entry['count']),
            'total_ms': round(entry['total_us'] / 1000.0, 3),
            'self_ms': round(entry['self_us'] / 1000.0, 3),
        }
        for category, entry in totals.items()
    ]
    categories.sort(key=lambda entry: (-entry['total_ms'], -entry['self_ms'], entry['category']))
    return {
        'trace': str(path),
        'events': len(events),
        'categories': categories[:10],
        'workload': {
            name: int(value) if value.is_integer() else value
            for name, value in sorted(counters.pop('workload', {}).items())
        },
        'memory': {
            name: int(value) if value.is_integer() else value
            for name, value in sorted(counters.get('memory', {}).items())
        },
        **{category: sorted(bucket) for category, bucket in sorted(counters.items()) if category != 'memory'},
    }


def _time_wrapper(rss_path: Path) -> list[str] | None:
    time_bin = '/usr/bin/time'
    if not Path(time_bin).is_file():
        return None
    if sys.platform == 'darwin':
        return [time_bin, '-l', '-o', str(rss_path)]
    return [time_bin, '-v', '-o', str(rss_path)]


def _parse_time_rss(rss_path: Path) -> int | None:
    if not rss_path.is_file():
        return None
    text = rss_path.read_text(encoding='utf-8', errors='replace')
    match = re.search(r'maximum resident set size[^0-9]*([0-9]+)', text, re.IGNORECASE)
    if not match:
        return None
    value = int(match.group(1))
    if sys.platform != 'darwin':
        # GNU time reports kilobytes.
        value *= 1024
    return value


def _fallback_rss_bytes() -> int | None:
    usage = resource.getrusage(resource.RUSAGE_CHILDREN)
    value = int(usage.ru_maxrss)
    if sys.platform != 'darwin':
        value *= 1024
    return value


def _tail(data: bytes | str | None) -> str:
    if data is None:
        return ''
    if isinstance(data, bytes):
        text = data.decode('utf-8', errors='replace')
    else:
        text = data
    return text[-MAX_TEXT_TAIL:]


def run_stage(
    name: str,
    command: list[str],
    cwd: Path,
    env: dict[str, str],
    trace_path: Path,
    timeout: float,
) -> dict[str, Any]:
    """Run one CLI stage with tracing enabled and collect metrics."""
    trace_path.parent.mkdir(parents=True, exist_ok=True)
    if trace_path.exists():
        trace_path.unlink()
    stage_env = dict(env)
    stage_env['JUX_TRACE_CHROME'] = str(trace_path)
    rss_path = trace_path.with_suffix('.rss.txt')
    if rss_path.exists():
        rss_path.unlink()
    wrapper = _time_wrapper(rss_path)
    wrapped = [*wrapper, *command] if wrapper else command
    started = time.perf_counter()
    timed_out = False
    try:
        completed = subprocess.run(
            wrapped,
            cwd=str(cwd),
            env=stage_env,
            capture_output=True,
            timeout=timeout,
            check=False,
        )
        returncode = completed.returncode
        stdout = completed.stdout
        stderr = completed.stderr
    except subprocess.TimeoutExpired as error:
        timed_out = True
        returncode = -1
        stdout = error.stdout or b''
        stderr = error.stderr or b''
    elapsed = time.perf_counter() - started
    peak_rss = _parse_time_rss(rss_path) or _fallback_rss_bytes()
    if rss_path.exists():
        rss_path.unlink()
    trace = parse_trace(trace_path)
    return {
        'name': name,
        'command': command,
        'cwd': str(cwd),
        'exit_code': returncode,
        'timed_out': timed_out,
        'wall_seconds': round(elapsed, 4),
        'peak_rss_bytes': peak_rss,
        'stdout_tail': _tail(stdout),
        'stderr_tail': _tail(stderr),
        'trace': trace,
    }


def _frame(message: dict[str, Any]) -> bytes:
    body = json.dumps(message, separators=(',', ':')).encode('utf-8')
    return f'Content-Length: {len(body)}\r\n\r\n'.encode('ascii') + body


class LspClient:
    """Minimal LSP Content-Length framing client over subprocess pipes."""

    def __init__(self, proc: subprocess.Popen[bytes]) -> None:
        self.proc = proc
        self.buffer = bytearray()

    def send(self, message: dict[str, Any]) -> None:
        assert self.proc.stdin is not None
        self.proc.stdin.write(_frame(message))
        self.proc.stdin.flush()

    def _read_more(self, deadline: float) -> None:
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise TimeoutError('timed out waiting for LSP message')
        assert self.proc.stdout is not None
        ready, _, _ = select.select([self.proc.stdout], [], [], remaining)
        if not ready:
            raise TimeoutError('timed out waiting for LSP message')
        chunk = os.read(self.proc.stdout.fileno(), 65536)
        if not chunk:
            raise EOFError('LSP server closed stdout')
        self.buffer.extend(chunk)

    def read(self, timeout: float = 60.0) -> dict[str, Any]:
        deadline = time.monotonic() + timeout
        while b'\r\n\r\n' not in self.buffer:
            self._read_more(deadline)
        separator = self.buffer.index(b'\r\n\r\n')
        header = bytes(self.buffer[:separator]).decode('ascii', errors='replace')
        length = None
        for line in header.split('\r\n'):
            if line.lower().startswith('content-length:'):
                length = int(line.split(':', 1)[1].strip())
                break
        if length is None or length < 0:
            raise ValueError('missing Content-Length in LSP message')
        body_start = separator + 4
        while len(self.buffer) < body_start + length:
            self._read_more(deadline)
        body = bytes(self.buffer[body_start : body_start + length])
        del self.buffer[: body_start + length]
        return json.loads(body.decode('utf-8'))

    def wait_for_id(self, request_id: int, timeout: float = 60.0) -> dict[str, Any]:
        deadline = time.monotonic() + timeout
        while True:
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise TimeoutError(f'timed out waiting for LSP response id={request_id}')
            message = self.read(remaining)
            if message.get('id') == request_id:
                return message


def run_lsp_session(
    command: list[str],
    cwd: Path,
    env: dict[str, str],
    trace_path: Path,
    settle_seconds: float,
    timeout: float,
) -> dict[str, Any]:
    """Run ``jux lsp`` headlessly, warm the index, capture workload and shutdown."""
    trace_path.parent.mkdir(parents=True, exist_ok=True)
    if trace_path.exists():
        trace_path.unlink()
    rss_path = trace_path.with_suffix('.rss.txt')
    if rss_path.exists():
        rss_path.unlink()
    stage_env = dict(env)
    stage_env['JUX_TRACE_CHROME'] = str(trace_path)
    wrapper = _time_wrapper(rss_path)
    wrapped = [*wrapper, *command] if wrapper else command
    stderr_path = trace_path.with_suffix('.stderr.log')
    started = time.perf_counter()
    workload: Any = None
    error_text = ''
    with stderr_path.open('wb') as stderr_handle:
        proc = subprocess.Popen(
            wrapped,
            cwd=str(cwd),
            env=stage_env,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=stderr_handle,
        )
        try:
            client = LspClient(proc)
            root = Path(cwd).resolve()
            client.send(
                {
                    'jsonrpc': '2.0',
                    'id': 1,
                    'method': 'initialize',
                    'params': {
                        'processId': None,
                        'rootUri': root.as_uri(),
                        'workspaceFolders': [{'uri': root.as_uri(), 'name': root.name or 'workspace'}],
                        'capabilities': {},
                        'initializationOptions': {},
                    },
                }
            )
            client.wait_for_id(1, timeout=min(timeout, 60.0))
            client.send({'jsonrpc': '2.0', 'method': 'initialized', 'params': {}})
            time.sleep(max(settle_seconds, 0.0))
            client.send({'jsonrpc': '2.0', 'id': 2, 'method': 'jux/workload', 'params': None})
            response = client.wait_for_id(2, timeout=min(timeout, 60.0))
            if 'error' not in response:
                workload = response.get('result')
            client.send({'jsonrpc': '2.0', 'id': 3, 'method': 'shutdown', 'params': None})
            client.wait_for_id(3, timeout=min(timeout, 30.0))
            client.send({'jsonrpc': '2.0', 'method': 'exit', 'params': None})
        except (TimeoutError, EOFError, ValueError, OSError, json.JSONDecodeError) as error:
            error_text = str(error)
        finally:
            if proc.stdin is not None:
                try:
                    proc.stdin.close()
                except OSError:
                    pass
            try:
                proc.wait(timeout=10.0)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait(timeout=10.0)
        returncode = proc.returncode
    elapsed = time.perf_counter() - started
    peak_rss = _parse_time_rss(rss_path) or _fallback_rss_bytes()
    if rss_path.exists():
        rss_path.unlink()
    trace = parse_trace(trace_path)
    stderr_tail = _tail(stderr_path.read_bytes()) if stderr_path.is_file() else ''
    return {
        'name': 'lsp',
        'command': command,
        'cwd': str(cwd),
        'exit_code': returncode if not error_text else -1,
        'timed_out': 'timed out' in error_text,
        'wall_seconds': round(elapsed, 4),
        'peak_rss_bytes': peak_rss,
        'workload_response': workload,
        'stdout_tail': '',
        'stderr_tail': stderr_tail or error_text,
        'error': error_text,
        'trace': trace,
    }


def generate_synthetic(root: Path, classes: int, force: bool) -> None:
    """Generate a deterministic Java workspace of roughly 100 lines per class."""
    if classes <= 0:
        raise ValueError('--synthetic-classes must be positive')
    if root.exists() and any(root.iterdir()) and not force:
        raise ValueError(f'synthetic directory is not empty: {root} (use --force to replace)')
    if force and root.exists():
        shutil.rmtree(root)
    source_dir = root / 'src' / 'main' / 'java' / 'com' / 'acme' / 'synthetic'
    source_dir.mkdir(parents=True, exist_ok=True)
    (root / 'jux.toml').write_text(
        '[package]\ngroup = "com.acme"\nname = "synthetic"\n',
        encoding='utf-8',
    )
    for index in range(classes):
        name = f'Type{index:05}'
        lines = [
            'package com.acme.synthetic;',
            '',
            'import java.util.ArrayList;',
            'import java.util.List;',
            'import java.util.Map;',
            '',
            f'/** Synthetic corpus type {index}. */',
            f'public class {name} {{',
            '    private final List<String> values = new ArrayList<>();',
            '    private int total;',
            '',
            f'    public {name}() {{',
            '        this.total = 0;',
            '    }',
        ]
        for method in range(8):
            lines.extend(
                [
                    '',
                    f'    public int compute{method}(String input, int count) {{',
                    '        if (input == null || input.isEmpty()) {',
                    '            return total;',
                    '        }',
                    f'        int result = count + {method};',
                    '        for (int i = 0; i < count; i++) {',
                    '            if (i % 2 == 0) {',
                    '                result += input.length();',
                    '            } else {',
                    '                result -= 1;',
                    '            }',
                    '        }',
                    '        values.add(input);',
                    '        total = total + result;',
                    '        return result;',
                    '    }',
                ]
            )
        lines.extend(['}', ''])
        (source_dir / f'{name}.java').write_text('\n'.join(lines), encoding='utf-8')


def git_commit(project: Path) -> str | None:
    try:
        result = subprocess.run(
            ['git', '-C', str(project), 'rev-parse', 'HEAD'],
            capture_output=True,
            text=True,
            timeout=10,
            check=False,
        )
    except (OSError, subprocess.TimeoutExpired):
        return None
    return result.stdout.strip() or None if result.returncode == 0 else None


def build_report(
    jux: str,
    project: Path,
    trace_dir: Path,
    settle_seconds: float,
    timeout: float,
    stages_to_run: list[str],
) -> dict[str, Any]:
    env = dict(os.environ)
    env.setdefault('NO_COLOR', '1')
    trace_dir.mkdir(parents=True, exist_ok=True)
    commands = {
        'fmt': [jux, 'fmt', '--check'],
        'lint': [jux, 'lint'],
        'check': [jux, 'check'],
    }
    stages: dict[str, Any] = {}
    for name in ['fmt', 'lint', 'check']:
        if name not in stages_to_run:
            continue
        stages[name] = run_stage(
            name,
            commands[name],
            project,
            env,
            trace_dir / f'{name}.json',
            timeout,
        )
    if 'lsp' in stages_to_run:
        stages['lsp'] = run_lsp_session(
            [jux, 'lsp'],
            project,
            env,
            trace_dir / 'lsp.json',
            settle_seconds,
            timeout,
        )
    return {
        'schema_version': REPORT_SCHEMA,
        'generated_at': time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime()),
        'platform': {
            'system': platform.system(),
            'release': platform.release(),
            'machine': platform.machine(),
        },
        'jux': jux,
        'project': str(project),
        'project_commit': git_commit(project),
        'stages': stages,
        'totals': {
            'wall_seconds': round(sum(stage['wall_seconds'] for stage in stages.values()), 4),
            'peak_rss_bytes': max(
                (stage['peak_rss_bytes'] or 0 for stage in stages.values()),
                default=0,
            ),
        },
    }


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--jux', default=os.environ.get('JUX_BIN', 'target/release/jux'), help='path to the jux binary')
    parser.add_argument('--project', type=Path, help='path to a Java project or workspace')
    parser.add_argument('--out', type=Path, required=True, help='path of the JSON baseline report to write')
    parser.add_argument('--trace-dir', type=Path, help='directory for per-stage Chrome traces (default: sibling of --out)')
    parser.add_argument('--lsp-settle-seconds', type=float, default=5.0, help='headless LSP warm-up wait before jux/workload')
    parser.add_argument('--timeout', type=float, default=600.0, help='per-stage timeout in seconds')
    parser.add_argument('--stages', default='fmt,lint,check,lsp', help='comma-separated stages to run')
    parser.add_argument('--synthetic-dir', type=Path, help='generate a synthetic workspace here and profile it')
    parser.add_argument('--synthetic-classes', type=int, default=6000, help='classes to generate (~100 LOC each)')
    parser.add_argument('--synthetic-force', action='store_true', help='replace an existing synthetic directory')
    args = parser.parse_args(argv)

    jux = str(Path(args.jux).resolve()) if os.sep in args.jux or args.jux.startswith('.') else args.jux
    if not (os.path.isfile(jux) and os.access(jux, os.X_OK)) and shutil.which(jux) is None:
        print(f'error: jux binary not found or not executable: {args.jux}', file=sys.stderr)
        return 2
    project: Path | None = args.project
    if args.synthetic_dir is not None:
        try:
            generate_synthetic(args.synthetic_dir, args.synthetic_classes, args.synthetic_force)
        except (OSError, ValueError) as error:
            print(f'error: {error}', file=sys.stderr)
            return 2
        project = args.synthetic_dir
    if project is None:
        print('error: either --project or --synthetic-dir is required', file=sys.stderr)
        return 2
    if not project.is_dir():
        print(f'error: project directory does not exist: {project}', file=sys.stderr)
        return 2
    stages = [stage.strip() for stage in args.stages.split(',') if stage.strip()]
    unknown = set(stages) - {'fmt', 'lint', 'check', 'lsp'}
    if unknown:
        print(f'error: unknown stages: {", ".join(sorted(unknown))}', file=sys.stderr)
        return 2
    trace_dir = args.trace_dir or args.out.with_name(args.out.stem + '-traces')
    report = build_report(
        jux,
        project.resolve(),
        trace_dir,
        args.lsp_settle_seconds,
        args.timeout,
        stages,
    )
    args.out.parent.mkdir(parents=True, exist_ok=True)
    args.out.write_text(json.dumps(report, indent=2, sort_keys=True) + '\n', encoding='utf-8')
    print(f'wrote {args.out} ({report["totals"]["wall_seconds"]:.2f}s total)')
    for name, stage in report['stages'].items():
        cats = ', '.join(
            f'{item["category"]}={item["total_ms"]:.1f}ms'
            for item in stage['trace']['categories'][:3]
        )
        rss = stage['peak_rss_bytes'] or 0
        print(f'{name}: exit={stage["exit_code"]} wall={stage["wall_seconds"]:.2f}s rss={rss / 1048576:.1f}MiB {cats}')
    return 0


if __name__ == '__main__':
    raise SystemExit(main())
