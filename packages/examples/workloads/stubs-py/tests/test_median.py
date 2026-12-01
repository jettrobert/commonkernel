import unittest

from stubs.median import median


class TestMedian(unittest.TestCase):
    def test_0(self):
        self.assertEqual(median([3, 1, 2]), 2.0)

    def test_1(self):
        self.assertEqual(median([4, 1, 3, 2]), 2.5)

    def test_2(self):
        self.assertEqual(median([7]), 7.0)

    def test_3(self):
        self.assertEqual(median([1, 1, 2, 2]), 1.5)
