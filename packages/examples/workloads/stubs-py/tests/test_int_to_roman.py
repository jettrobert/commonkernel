import unittest

from stubs.int_to_roman import int_to_roman


class TestIntToRoman(unittest.TestCase):
    def test_0(self):
        self.assertEqual(int_to_roman(3), 'III')

    def test_1(self):
        self.assertEqual(int_to_roman(4), 'IV')

    def test_2(self):
        self.assertEqual(int_to_roman(58), 'LVIII')

    def test_3(self):
        self.assertEqual(int_to_roman(1994), 'MCMXCIV')

    def test_4(self):
        self.assertEqual(int_to_roman(3999), 'MMMCMXCIX')
