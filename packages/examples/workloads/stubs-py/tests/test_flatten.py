import unittest

from stubs.flatten import flatten


class TestFlatten(unittest.TestCase):
    def test_0(self):
        self.assertEqual(flatten([1, [2, [3, []], 4]]), [1, 2, 3, 4])

    def test_1(self):
        self.assertEqual(flatten([]), [])

    def test_2(self):
        self.assertEqual(flatten([[[]]]), [])

    def test_3(self):
        self.assertEqual(flatten(['a', ['b']]), ['a', 'b'])
