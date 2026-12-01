import unittest

from stubs.caesar_cipher import caesar_cipher


class TestCaesarCipher(unittest.TestCase):
    def test_0(self):
        self.assertEqual(caesar_cipher('Hello, World!', 3), 'Khoor, Zruog!')

    def test_1(self):
        self.assertEqual(caesar_cipher('abc', -1), 'zab')

    def test_2(self):
        self.assertEqual(caesar_cipher('xyz', 29), 'abc')

    def test_3(self):
        self.assertEqual(caesar_cipher('', 5), '')
