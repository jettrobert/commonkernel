import unittest

from stubs.format_bytes import format_bytes


class TestFormatBytes(unittest.TestCase):
    def test_0(self):
        self.assertEqual(format_bytes(512), '512 B')

    def test_1(self):
        self.assertEqual(format_bytes(0), '0 B')

    def test_2(self):
        self.assertEqual(format_bytes(1536), '1.5 KiB')

    def test_3(self):
        self.assertEqual(format_bytes(1048576), '1.0 MiB')

    def test_4(self):
        self.assertEqual(format_bytes(1073741824 * 3), '3.0 GiB')
