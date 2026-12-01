def dedupe_preserve_order(items: list) -> list:
    """`items` without repeats, keeping each value's first occurrence in order.
    dedupe_preserve_order([3, 1, 3, 2, 1]) == [3, 1, 2].
    """
    seen = set()
    out = []
    for x in items:
        if x not in seen:
            seen.add(x)
            out.append(x)
    return out
