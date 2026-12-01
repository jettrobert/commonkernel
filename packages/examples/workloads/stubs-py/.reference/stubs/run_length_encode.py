def run_length_encode(s: str) -> str:
    """Each run of the same character as the character followed by the run length.
    run_length_encode('aaabcc') == 'a3b1c2'; run_length_encode('') == ''.
    """
    out = ''
    i = 0
    while i < len(s):
        j = i
        while j < len(s) and s[j] == s[i]:
            j += 1
        out += f'{s[i]}{j - i}'
        i = j
    return out
