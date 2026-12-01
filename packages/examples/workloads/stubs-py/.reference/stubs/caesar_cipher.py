def caesar_cipher(text: str, shift: int) -> str:
    """Shift ASCII letters by `shift` places (may be negative or > 26), keeping case; other characters unchanged.
    caesar_cipher('Hello, World!', 3) == 'Khoor, Zruog!'.
    """
    out = ''
    for c in text:
        if 'a' <= c <= 'z':
            out += chr((ord(c) - 97 + shift) % 26 + 97)
        elif 'A' <= c <= 'Z':
            out += chr((ord(c) - 65 + shift) % 26 + 65)
        else:
            out += c
    return out
