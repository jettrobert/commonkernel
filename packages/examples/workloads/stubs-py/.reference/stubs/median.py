def median(values: list) -> float:
    """Median of a non-empty list of numbers, as a float (mean of the two middle values for even lengths). The input is not modified.
    median([3, 1, 2]) == 2.0; median([4, 1, 3, 2]) == 2.5.
    """
    s = sorted(values)
    k = len(s) // 2
    return float(s[k]) if len(s) % 2 else (s[k - 1] + s[k]) / 2
