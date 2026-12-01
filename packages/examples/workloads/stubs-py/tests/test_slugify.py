import unittest

from stubs.slugify import slugify


class TestSlugify(unittest.TestCase):
    def test_0(self):
        self.assertEqual(slugify('Hello, World!'), 'hello-world')

    def test_1(self):
        self.assertEqual(slugify('  --A  b--  '), 'a-b')

    def test_2(self):
        self.assertEqual(slugify('!!!'), '')

    def test_3(self):
        self.assertEqual(slugify('Rust 1.97 is out'), 'rust-1-97-is-out')

    def test_4(self):
        self.assertEqual(slugify('café'), 'caf')
