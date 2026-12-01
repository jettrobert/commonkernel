def slugify(text: str) -> str:
    """Lower-case `text`, replace every run of characters that are not ASCII letters or digits with a single hyphen, and strip hyphens from both ends.
    slugify('Hello, World!') == 'hello-world'; slugify('  --A  b--  ') == 'a-b'; slugify('!!!') == ''.
    """
    import re
    return re.sub(r'[^a-z0-9]+', '-', text.lower()).strip('-')
