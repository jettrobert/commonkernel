def is_balanced(s: str) -> bool:
    """True if every (, [ and { in `s` is closed by the matching bracket in the right order. Other characters are ignored.
    is_balanced('a(b[c]{d})') is True; is_balanced('(]') is False.
    """
    pairs = {')': '(', ']': '[', '}': '{'}
    stack = []
    for c in s:
        if c in '([{':
            stack.append(c)
        elif c in pairs:
            if not stack or stack.pop() != pairs[c]:
                return False
    return not stack
