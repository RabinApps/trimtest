- trimtest no longer stops with an error on a Rust file that has a string with a line starting with "use". Such a line
  could also hide the real `use` after it, so that a change missed a test; it no longer does.
- Python tests in a project without `pyproject.toml`, `conftest.py` or another config file are now found, when they use
  unittest or import pytest. They run from the directory that holds their `tests` directory. To leave such a project
  out, name it in `exclude_projects`.
- Tests of Vite+ projects (`vite-plus/test`) are now found, and run with `vp test`.
