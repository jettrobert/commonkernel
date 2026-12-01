import unittest

from stubs.dedupe_preserve_order import dedupe_preserve_order


class TestDedupePreserveOrder(unittest.TestCase):
    def test_0(self):
        self.assertEqual(dedupe_preserve_order([3, 1, 3, 2, 1]), [3, 1, 2])

    def test_1(self):
        self.assertEqual(dedupe_preserve_order([]), [])

    def test_2(self):
        self.assertEqual(dedupe_preserve_order(['a', 'a']), ['a'])
