import unittest

from stubs.chunk import chunk


class TestChunk(unittest.TestCase):
    def test_0(self):
        self.assertEqual(chunk([1, 2, 3, 4, 5], 2), [[1, 2], [3, 4], [5]])

    def test_1(self):
        self.assertEqual(chunk([], 3), [])

    def test_2(self):
        self.assertEqual(chunk([1, 2], 5), [[1, 2]])

    def test_3(self):
        self.assertEqual(chunk([1, 2, 3], 1), [[1], [2], [3]])
