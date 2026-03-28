"""dx language toolchain — type-checked Python superset for ML.

Usage:
    import dx_lang

    # Type-check source code
    diagnostics = dx_lang.check(source)

    # Transpile to Python/PyTorch/JAX
    code = dx_lang.transpile(source, "pytorch")

    # In Jupyter/Colab:
    %load_ext dx_lang
    # Then use %%dx cell magic
"""

from dx_lang.dx_lang import check, transpile, parse, lint, __version__


def load_ipython_extension(ipython):
    """Called by %load_ext dx_lang."""
    from dx_lang._magic import DxMagics
    ipython.register_magics(DxMagics)
