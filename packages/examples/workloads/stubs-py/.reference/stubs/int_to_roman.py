def int_to_roman(n: int) -> str:
    """Roman numeral for 1 <= n <= 3999, using subtractive pairs (IV, IX, XL, XC, CD, CM).
    int_to_roman(1994) == 'MCMXCIV'.
    """
    pairs = [(1000, 'M'), (900, 'CM'), (500, 'D'), (400, 'CD'), (100, 'C'), (90, 'XC'), (50, 'L'), (40, 'XL'), (10, 'X'), (9, 'IX'), (5, 'V'), (4, 'IV'), (1, 'I')]
    out = ''
    for v, r in pairs:
        while n >= v:
            out += r
            n -= v
    return out
