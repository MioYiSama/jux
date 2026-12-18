import json
import subprocess
import unittest

from check_sema_corpus import validate


class SemanticCorpusGateTest(unittest.TestCase):
    def result(self, count=2, diagnostics=None, code=0, stderr=b''):
        report = {'summary': {'checked_files': count},
                  'diagnostics': [] if diagnostics is None else diagnostics}
        return subprocess.CompletedProcess([], code, json.dumps(report).encode(), stderr)

    def test_complete_and_expected_diagnostics(self):
        self.assertEqual(validate(self.result(diagnostics=[{}], code=1), 2), (2, 1))

    def test_incomplete_or_cascading_reports_are_rejected(self):
        with self.assertRaisesRegex(ValueError, 'checked_files'):
            validate(self.result(count=1), 2)
        with self.assertRaisesRegex(ValueError, 'avalanche'):
            validate(self.result(diagnostics=[{}] * 21), 2)

    def test_crash_and_panic_are_rejected(self):
        with self.assertRaisesRegex(ValueError, 'check failed'):
            validate(self.result(code=2), 2)
        with self.assertRaisesRegex(ValueError, 'panicked'):
            validate(self.result(stderr=b'thread panicked at test'), 2)


if __name__ == '__main__':
    unittest.main()
