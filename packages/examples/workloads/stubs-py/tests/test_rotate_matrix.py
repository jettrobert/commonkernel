import unittest

from stubs.rotate_matrix import rotate_matrix


class TestRotateMatrix(unittest.TestCase):
    def test_0(self):
        self.assertEqual(rotate_matrix([[1, 2], [3, 4]]), [[3, 1], [4, 2]])

    def test_1(self):
        self.assertEqual(rotate_matrix([[1, 2, 3]]), [[1], [2], [3]])

    def test_2(self):
        self.assertEqual(rotate_matrix([]), [])
