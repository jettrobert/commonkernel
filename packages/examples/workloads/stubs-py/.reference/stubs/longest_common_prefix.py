def longest_common_prefix(words: list) -> str:
    """The longest string that every word starts with ('' for an empty list).
    longest_common_prefix(['flower', 'flow', 'flight']) == 'fl'.
    """
    if not words:
        return ''
    p = words[0]
    for w in words[1:]:
        while not w.startswith(p):
            p = p[:-1]
    return p
