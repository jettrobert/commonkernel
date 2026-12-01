import unittest

from stubs.word_frequencies import word_frequencies


class TestWordFrequencies(unittest.TestCase):
    def test_0(self):
        self.assertEqual(word_frequencies("It's a test. A TEST!"), {"it's": 1, 'a': 2, 'test': 2})

    def test_1(self):
        self.assertEqual(word_frequencies(''), {})

    def test_2(self):
        self.assertEqual(word_frequencies('one, two; two'), {'one': 1, 'two': 2})
