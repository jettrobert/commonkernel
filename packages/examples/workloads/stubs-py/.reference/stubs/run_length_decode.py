def run_length_decode(s: str) -> str:
    """Inverse of run_length_encode: each character is followed by its count (one or more digits). Characters are never digits.
    run_length_decode('a3b1c2') == 'aaabcc'.
    """
    import re
    return ''.join(c * int(n) for c, n in re.findall(r'(\D)(\d+)', s))
