import unittest

from stubs.camel_to_snake import camel_to_snake


class TestCamelToSnake(unittest.TestCase):
    def test_0(self):
        self.assertEqual(camel_to_snake('parseHTTPResponse'), 'parse_http_response')

    def test_1(self):
        self.assertEqual(camel_to_snake('Version2Update'), 'version2_update')

    def test_2(self):
        self.assertEqual(camel_to_snake('simple'), 'simple')

    def test_3(self):
        self.assertEqual(camel_to_snake('HTMLParser'), 'html_parser')
