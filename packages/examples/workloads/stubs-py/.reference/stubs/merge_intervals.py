def merge_intervals(intervals: list) -> list:
    """Merge overlapping or touching [start, end] intervals; return them sorted by start as lists.
    merge_intervals([[5, 6], [1, 3], [2, 4]]) == [[1, 4], [5, 6]]; [[1, 2], [2, 3]] merges to [[1, 3]].
    """
    out = []
    for s, e in sorted(intervals):
        if out and s <= out[-1][1]:
            out[-1][1] = max(out[-1][1], e)
        else:
            out.append([s, e])
    return out
