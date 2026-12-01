def parse_duration(s: str) -> int:
    """Seconds in a duration written as optional parts in the order h, m, s, each a whole number followed by its unit, no spaces.
    parse_duration('1h30m15s') == 5415; parse_duration('45m') == 2700; parse_duration('0s') == 0.
    """
    raise NotImplementedError
