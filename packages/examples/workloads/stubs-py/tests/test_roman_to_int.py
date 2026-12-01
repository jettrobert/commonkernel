import unittest

from stubs.roman_to_int import roman_to_int


class TestRomanToInt(unittest.TestCase):
    def test_0(self):
        self.assertEqual(roman_to_int('III'), 3)

    def test_1(self):
        self.assertEqual(roman_to_int('IV'), 4)

    def test_2(self):
        self.assertEqual(roman_to_int('IX'), 9)

    def test_3(self):
        self.assertEqual(roman_to_int('LVIII'), 58)

    def test_4(self):
        self.assertEqual(roman_to_int('MCMXCIV'), 1994)

    def test_5(self):
        self.assertEqual(roman_to_int('MMMCMXCIX'), 3999)
