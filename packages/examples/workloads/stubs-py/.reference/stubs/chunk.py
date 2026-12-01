def chunk(items: list, size: int) -> list:
    """Split `items` into consecutive lists of length `size` (size >= 1); the last may be shorter.
    chunk([1, 2, 3, 4, 5], 2) == [[1, 2], [3, 4], [5]]; chunk([], 3) == [].
    """
    return [items[i:i + size] for i in range(0, len(items), size)]
