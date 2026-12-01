def is_valid_isbn10(s: str) -> bool:
    """True if `s` (hyphens ignored) is 10 characters, the first nine digits and the last a digit or 'X' (=10), and the weighted sum (10*d1 + 9*d2 + ... + 1*d10) is divisible by 11.
    is_valid_isbn10('0-306-40615-2') is True.
    """
    raise NotImplementedError
