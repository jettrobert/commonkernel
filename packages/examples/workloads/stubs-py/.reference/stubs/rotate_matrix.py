def rotate_matrix(m: list) -> list:
    """The matrix (a list of equal-length rows) rotated 90 degrees clockwise, as a new list.
    rotate_matrix([[1, 2], [3, 4]]) == [[3, 1], [4, 2]].
    """
    return [list(row) for row in zip(*m[::-1])]
