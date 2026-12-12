import json
import subprocess
import unittest

from check_lint_corpus import check_result, validate


class CorpusGateTest(unittest.TestCase):
    def report(self, checked=2, diagnostics=None):
        return {'summary': {'checked_files': checked, 'total': 1},
                'diagnostics': [1] if diagnostics is None else diagnostics}

    def test_incomplete_rejected(self):
        with self.assertRaisesRegex(ValueError, r'actual 1, expected 2'):
            validate(self.report(1), 2)

    def test_complete_accepted(self):
        self.assertEqual(validate(self.report(), 2), 2)

    def test_missing_and_invalid_count_rejected(self):
        for actual in (None, '2', 2.0, True, -1):
            with self.subTest(actual=actual), self.assertRaises(ValueError):
                validate(self.report(actual), 2)
        with self.assertRaises(ValueError):
            validate({'summary': {}, 'diagnostics': [1]}, 2)

    def test_empty_diagnostics_rejected(self):
        with self.assertRaises(ValueError):
            validate(self.report(diagnostics=[]), 2)

    def test_process_failure_and_stderr_rejected(self):
        stdout = json.dumps(self.report()).encode()
        for code, stderr in ((2, b''), (0, b'error')):
            with self.subTest(code=code), self.assertRaises(ValueError):
                check_result(subprocess.CompletedProcess([], code, stdout, stderr), 2)
        for code in (0, 1):
            self.assertEqual(check_result(subprocess.CompletedProcess([], code, stdout, b''), 2), (2, 1))


if __name__ == '__main__':
    unittest.main()
