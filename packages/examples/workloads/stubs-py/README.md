# stubs-py

Twenty small Python functions to implement. Each lives in its own file, `stubs/<name>.py`, as a
signature, a docstring that says exactly what it must do, and `raise NotImplementedError`.
Each has its own tests in `tests/test_<name>.py`.

Implement a function by writing its whole file back with the body filled in. Keep the
signature and the docstring. Standard library only.

Tests run with `python3 -m unittest discover -s tests -t . -v` from this directory.
