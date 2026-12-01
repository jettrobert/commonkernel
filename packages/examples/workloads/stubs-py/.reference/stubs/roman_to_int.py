def roman_to_int(s: str) -> int:
    """Value of a Roman numeral (I V X L C D M, subtractive pairs IV IX XL XC CD CM). Input is valid and uppercase.
    roman_to_int('MCMXCIV') == 1994.
    """
    vals = {'I': 1, 'V': 5, 'X': 10, 'L': 50, 'C': 100, 'D': 500, 'M': 1000}
    total = 0
    for i, c in enumerate(s):
        v = vals[c]
        total += -v if i + 1 < len(s) and vals[s[i + 1]] > v else v
    return total
