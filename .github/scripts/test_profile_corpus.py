import json
import tempfile
import unittest
from pathlib import Path

from profile_corpus import generate_synthetic, parse_trace


class ProfileCorpusTest(unittest.TestCase):
    def test_parse_trace_ranks_total_and_self_time(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / 'trace.json'
            path.write_text(
                json.dumps(
                    {
                        'traceEvents': [
                            {'name': 'outer', 'cat': 'parse', 'ph': 'X', 'ts': 0, 'dur': 100, 'tid': 1},
                            {'name': 'inner', 'cat': 'stub', 'ph': 'X', 'ts': 10, 'dur': 30, 'tid': 1},
                            {'name': 'other', 'cat': 'lint', 'ph': 'X', 'ts': 200, 'dur': 50, 'tid': 2},
                            {'name': 'infer_body', 'cat': 'workload', 'ph': 'C', 'ts': 0, 'tid': 1, 'args': {'value': 7}},
                            {'name': 'rss_bytes', 'cat': 'memory', 'ph': 'C', 'ts': 0, 'tid': 1, 'args': {'value': 1024}},
                        ]
                    }
                ),
                encoding='utf-8',
            )
            summary = parse_trace(path)
        self.assertEqual(summary['events'], 5)
        categories = {entry['category']: entry for entry in summary['categories']}
        self.assertEqual(categories['parse']['total_ms'], 0.1)
        # Self time excludes the nested stub span.
        self.assertAlmostEqual(categories['parse']['self_ms'], 0.07)
        self.assertAlmostEqual(categories['stub']['self_ms'], 0.03)
        self.assertAlmostEqual(categories['lint']['total_ms'], 0.05)
        self.assertEqual(summary['workload'], {'infer_body': 7})
        self.assertEqual(summary['memory'], {'rss_bytes': 1024})
        self.assertEqual(summary['categories'][0]['category'], 'parse')

    def test_parse_trace_handles_missing_or_invalid_files(self):
        with tempfile.TemporaryDirectory() as directory:
            missing = parse_trace(Path(directory) / 'missing.json')
            self.assertEqual(missing['categories'], [])
            broken = Path(directory) / 'broken.json'
            broken.write_text('{not json', encoding='utf-8')
            self.assertIn('error', parse_trace(broken))
            empty = Path(directory) / 'empty.json'
            empty.write_text('', encoding='utf-8')
            self.assertEqual(parse_trace(empty)['events'], 0)

    def test_generate_synthetic_creates_workspace(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory) / 'synthetic'
            generate_synthetic(root, 3, False)
            manifest = (root / 'jux.toml').read_text(encoding='utf-8')
            self.assertIn('name = "synthetic"', manifest)
            files = sorted((root / 'src' / 'main' / 'java' / 'com' / 'acme' / 'synthetic').glob('*.java'))
            self.assertEqual([path.name for path in files], ['Type00000.java', 'Type00001.java', 'Type00002.java'])
            self.assertGreater(len(files[0].read_text(encoding='utf-8').splitlines()), 80)
            with self.assertRaises(ValueError):
                generate_synthetic(root, 3, False)


if __name__ == '__main__':
    unittest.main()
