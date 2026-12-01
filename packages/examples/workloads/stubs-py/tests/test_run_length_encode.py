import unittest

from stubs.run_length_encode import run_length_encode


class TestRunLengthEncode(unittest.TestCase):
    def test_0(self):
        self.assertEqual(run_length_encode('aaabcc'), 'a3b1c2')

    def test_1(self):
        self.assertEqual(run_length_encode(''), '')

    def test_2(self):
        self.assertEqual(run_length_encode('z'), 'z1')

    def test_3(self):
        self.assertEqual(run_length_encode('aaaaaaaaaaaab'), 'a12b1')
