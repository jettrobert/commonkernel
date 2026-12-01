import unittest

from stubs.is_valid_isbn10 import is_valid_isbn10


class TestIsValidIsbn10(unittest.TestCase):
    def test_0(self):
        self.assertEqual(is_valid_isbn10('0-306-40615-2'), True)

    def test_1(self):
        self.assertEqual(is_valid_isbn10('0306406153'), False)

    def test_2(self):
        self.assertEqual(is_valid_isbn10('043942089X'), True)

    def test_3(self):
        self.assertEqual(is_valid_isbn10('12345'), False)

    def test_4(self):
        self.assertEqual(is_valid_isbn10('X123456788'), False)
