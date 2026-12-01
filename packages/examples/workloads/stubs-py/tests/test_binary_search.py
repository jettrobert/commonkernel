import unittest

from stubs.binary_search import binary_search


class TestBinarySearch(unittest.TestCase):
    def test_0(self):
        self.assertEqual(binary_search([1, 3, 5, 7], 5), 2)

    def test_1(self):
        self.assertEqual(binary_search([1, 3, 5, 7], 4), -1)

    def test_2(self):
        self.assertEqual(binary_search([], 1), -1)

    def test_3(self):
        self.assertEqual(binary_search([2], 2), 0)

    def test_4(self):
        self.assertEqual(binary_search([1, 3, 5, 7], 7), 3)
