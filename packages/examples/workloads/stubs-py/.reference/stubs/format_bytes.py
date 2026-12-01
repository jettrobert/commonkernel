def format_bytes(n: int) -> str:
    """Human-readable size with binary units B, KiB, MiB, GiB, TiB: the largest unit with value >= 1, one decimal place except for bytes.
    format_bytes(512) == '512 B'; format_bytes(1536) == '1.5 KiB'; format_bytes(1048576) == '1.0 MiB'.
    """
    units = ['B', 'KiB', 'MiB', 'GiB', 'TiB']
    if n < 1024:
        return f'{n} B'
    v = float(n)
    i = 0
    while v >= 1024 and i < len(units) - 1:
        v /= 1024
        i += 1
    return f'{v:.1f} {units[i]}'
