import unittest

from stubs.merge_intervals import merge_intervals


class TestMergeIntervals(unittest.TestCase):
    def test_0(self):
        self.assertEqual(merge_intervals([[5, 6], [1, 3], [2, 4]]), [[1, 4], [5, 6]])

    def test_1(self):
        self.assertEqual(merge_intervals([[1, 2], [2, 3]]), [[1, 3]])

    def test_2(self):
        self.assertEqual(merge_intervals([]), [])

    def test_3(self):
        self.assertEqual(merge_intervals([[1, 10], [2, 3]]), [[1, 10]])
