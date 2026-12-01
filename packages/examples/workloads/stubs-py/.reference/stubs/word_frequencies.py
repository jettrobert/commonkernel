def word_frequencies(text: str) -> dict:
    """Count words, case-insensitively. A word is a maximal run of ASCII letters or apostrophes; keys are lower-case.
    word_frequencies("It's a test. A TEST!") == {"it's": 1, 'a': 2, 'test': 2}.
    """
    import re
    out = {}
    for w in re.findall(r"[A-Za-z']+", text):
        w = w.lower()
        out[w] = out.get(w, 0) + 1
    return out
