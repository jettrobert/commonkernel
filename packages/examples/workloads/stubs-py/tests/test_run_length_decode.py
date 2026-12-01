import unittest

from stubs.run_length_decode import run_length_decode


class TestRunLengthDecode(unittest.TestCase):
    def test_0(self):
        self.assertEqual(run_length_decode('a3b1c2'), 'aaabcc')

    def test_1(self):
        self.assertEqual(run_length_decode(''), '')

    def test_2(self):
        self.assertEqual(run_length_decode('a12b1'), 'aaaaaaaaaaaab')

    def test_3(self):
        self.assertEqual(run_length_decode('x1'), 'x')
