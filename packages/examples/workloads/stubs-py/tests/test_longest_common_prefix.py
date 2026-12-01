import unittest

from stubs.longest_common_prefix import longest_common_prefix


class TestLongestCommonPrefix(unittest.TestCase):
    def test_0(self):
        self.assertEqual(longest_common_prefix(['flower', 'flow', 'flight']), 'fl')

    def test_1(self):
        self.assertEqual(longest_common_prefix([]), '')

    def test_2(self):
        self.assertEqual(longest_common_prefix(['dog', 'racecar']), '')

    def test_3(self):
        self.assertEqual(longest_common_prefix(['same']), 'same')
