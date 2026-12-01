def flatten(items: list) -> list:
    """All non-list values from arbitrarily nested lists, in order.
    flatten([1, [2, [3, []], 4]]) == [1, 2, 3, 4].
    """
    out = []
    for x in items:
        if isinstance(x, list):
            out.extend(flatten(x))
        else:
            out.append(x)
    return out
