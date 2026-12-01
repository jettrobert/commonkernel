import unittest

from stubs.parse_duration import parse_duration


class TestParseDuration(unittest.TestCase):
    def test_0(self):
        self.assertEqual(parse_duration('1h30m15s'), 5415)

    def test_1(self):
        self.assertEqual(parse_duration('45m'), 2700)

    def test_2(self):
        self.assertEqual(parse_duration('0s'), 0)

    def test_3(self):
        self.assertEqual(parse_duration('2h'), 7200)

    def test_4(self):
        self.assertEqual(parse_duration('1h5s'), 3605)
