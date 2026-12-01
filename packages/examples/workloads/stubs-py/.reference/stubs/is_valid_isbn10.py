def is_valid_isbn10(s: str) -> bool:
    """True if `s` (hyphens ignored) is 10 characters, the first nine digits and the last a digit or 'X' (=10), and the weighted sum (10*d1 + 9*d2 + ... + 1*d10) is divisible by 11.
    is_valid_isbn10('0-306-40615-2') is True.
    """
    s = s.replace('-', '')
    if len(s) != 10 or not s[:9].isdigit() or not (s[9].isdigit() or s[9] == 'X'):
        return False
    digits = [int(c) for c in s[:9]] + [10 if s[9] == 'X' else int(s[9])]
    return sum((10 - i) * d for i, d in enumerate(digits)) % 11 == 0
