"""Tests for the dx_lang IPython magic — structure and formatting only.

These tests verify the Python-side logic without requiring the native module
to be compiled. For full integration tests, build with `maturin develop` first.
"""

import sys
import os

# Add the Python source to path so we can import the magic module directly
sys.path.insert(0, os.path.join(os.path.dirname(__file__), "..", "python"))

# Import directly from _magic to avoid __init__.py trying to load the native module
import importlib.util
_magic_path = os.path.join(os.path.dirname(__file__), "..", "python", "dx_lang", "_magic.py")
spec = importlib.util.spec_from_file_location("dx_lang._magic", _magic_path,
    submodule_search_locations=[])
_magic_mod = importlib.util.module_from_spec(spec)
# Mock IPython dependency
import types
ipython_mock = types.ModuleType("IPython")
ipython_mock.core = types.ModuleType("IPython.core")
ipython_mock.core.magic = types.ModuleType("IPython.core.magic")
ipython_mock.core.magic.Magics = type("Magics", (), {})
ipython_mock.core.magic.magics_class = lambda cls: cls
ipython_mock.core.magic.cell_magic = lambda f: f
ipython_mock.display = types.ModuleType("IPython.display")
ipython_mock.display.display = lambda *a, **kw: None
ipython_mock.display.HTML = lambda s: s
sys.modules["IPython"] = ipython_mock
sys.modules["IPython.core"] = ipython_mock.core
sys.modules["IPython.core.magic"] = ipython_mock.core.magic
sys.modules["IPython.display"] = ipython_mock.display
# Mock dx_lang for the import
dx_lang_mock = types.ModuleType("dx_lang")
sys.modules["dx_lang"] = dx_lang_mock
spec.loader.exec_module(_magic_mod)

_format_diagnostics_text = _magic_mod._format_diagnostics_text
_format_diagnostics_html = _magic_mod._format_diagnostics_html


def test_format_text_empty():
    assert _format_diagnostics_text([]) == ""


def test_format_text_single_error():
    diags = [{"line": 5, "col": 3, "message": "dimension mismatch", "severity": "error"}]
    result = _format_diagnostics_text(diags)
    assert "ERROR" in result
    assert "line 5:3" in result
    assert "dimension mismatch" in result


def test_format_text_warning():
    diags = [{"line": 1, "col": 1, "message": "unused var", "severity": "warning"}]
    result = _format_diagnostics_text(diags)
    assert "WARNING" in result


def test_format_html_empty():
    assert _format_diagnostics_html([], []) is None


def test_format_html_with_source():
    diags = [{"line": 2, "col": 5, "message": "type error", "severity": "error"}]
    source_lines = ["import numpy as np", "x = np.zeros(3, 4)", "print(x)"]
    result = _format_diagnostics_html(diags, source_lines)
    assert result is not None
    assert "type error" in result
    assert "np.zeros(3, 4)" in result
    assert "#f44747" in result  # error color


def test_format_html_warning_color():
    diags = [{"line": 1, "col": 1, "message": "unused", "severity": "warning"}]
    result = _format_diagnostics_html(diags, ["x = 1"])
    assert "#cca700" in result  # warning color


def test_format_html_escapes_html():
    diags = [{"line": 1, "col": 1, "message": "bad", "severity": "error"}]
    source_lines = ["x = a < b & c > d"]
    result = _format_diagnostics_html(diags, source_lines)
    assert "&lt;" in result
    assert "&gt;" in result
    assert "&amp;" in result


if __name__ == "__main__":
    test_format_text_empty()
    test_format_text_single_error()
    test_format_text_warning()
    test_format_html_empty()
    test_format_html_with_source()
    test_format_html_warning_color()
    test_format_html_escapes_html()
    print("All tests passed!")
