def binary_search(items: list, target) -> int:
    """Index of `target` in the ascending list `items`, or -1 if absent. Values are distinct.
    binary_search([1, 3, 5, 7], 5) == 2; binary_search([1, 3, 5, 7], 4) == -1.
    """
    lo, hi = 0, len(items) - 1
    while lo <= hi:
        mid = (lo + hi) // 2
        if items[mid] == target:
            return mid
        if items[mid] < target:
            lo = mid + 1
        else:
            hi = mid - 1
    return -1
