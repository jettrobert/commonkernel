def camel_to_snake(name: str) -> str:
    """camelCase or PascalCase to snake_case: an underscore before each upper-case letter that follows a lower-case letter or digit, or that starts a capitalised word after an acronym; then lower-case everything.
    camel_to_snake('parseHTTPResponse') == 'parse_http_response'; camel_to_snake('Version2Update') == 'version2_update'.
    """
    import re
    s = re.sub(r'([a-z0-9])([A-Z])', r'\1_\2', name)
    s = re.sub(r'([A-Z]+)([A-Z][a-z])', r'\1_\2', s)
    return s.lower()
