"""IPython/Jupyter cell magic for dx.

Usage in a notebook:
    %load_ext dx_lang

    %%dx
    w: Tensor[784, 128] = np.random.randn(784, 128)
    b: Tensor[128] = np.zeros(128)
    y = w @ x + b

    %%dx --target pytorch
    ...

    %%dx --check-only
    ...
"""

from IPython.core.magic import Magics, magics_class, cell_magic
from IPython.display import display, HTML

import dx_lang


def _format_diagnostics_html(diagnostics, source_lines):
    """Render diagnostics as colored HTML for notebook display."""
    if not diagnostics:
        return None

    parts = []
    parts.append('<div style="font-family: monospace; font-size: 13px; '
                 'padding: 8px 12px; border-radius: 4px; '
                 'background: #1e1e1e; color: #d4d4d4;">')

    for d in diagnostics:
        line = d.get("line", 0)
        col = d.get("col", 0)
        msg = d.get("message", "")
        sev = d.get("severity", "error")

        if sev == "error":
            color = "#f44747"
            icon = "\u2716"  # ✖
        else:
            color = "#cca700"
            icon = "\u26a0"  # ⚠

        # Show the source line if available
        src_line = ""
        if 0 < line <= len(source_lines):
            escaped = (source_lines[line - 1]
                       .replace("&", "&amp;")
                       .replace("<", "&lt;")
                       .replace(">", "&gt;"))
            src_line = (f'<div style="color: #808080; margin-top: 4px;">'
                        f'  {line} | {escaped}</div>')

        parts.append(
            f'{src_line}'
            f'<div style="color: {color}; margin-bottom: 6px;">'
            f'  {icon} <b>line {line}:{col}</b> — {msg}</div>'
        )

    parts.append('</div>')
    return ''.join(parts)


def _format_diagnostics_text(diagnostics):
    """Plain text fallback for terminals."""
    lines = []
    for d in diagnostics:
        sev = d.get("severity", "error")
        prefix = "ERROR" if sev == "error" else "WARNING"
        lines.append(f"  {prefix} line {d.get('line', '?')}:{d.get('col', '?')}: "
                      f"{d.get('message', '')}")
    return "\n".join(lines)


@magics_class
class DxMagics(Magics):
    """%%dx cell magic — type-check and run dx code in Jupyter/Colab."""

    @cell_magic
    def dx(self, line, cell):
        """Type-check dx source, display diagnostics, transpile and execute.

        Options (on the %%dx line):
            --target pytorch|jax|python   Transpile target (default: python)
            --check-only                  Type-check without executing
            --no-check                    Skip type checking, just transpile
            --show-code                   Print the transpiled Python code
        """
        # Parse options
        args = line.strip().split()
        target = "python"
        check_only = False
        no_check = False
        show_code = False

        i = 0
        while i < len(args):
            if args[i] == "--target" and i + 1 < len(args):
                target = args[i + 1]
                i += 2
            elif args[i] == "--check-only":
                check_only = True
                i += 1
            elif args[i] == "--no-check":
                no_check = True
                i += 1
            elif args[i] == "--show-code":
                show_code = True
                i += 1
            else:
                i += 1

        source_lines = cell.split("\n")

        # Type-check
        has_errors = False
        if not no_check:
            diagnostics = dx_lang.check(cell)
            if diagnostics:
                errors = [d for d in diagnostics if d.get("severity") == "error"]
                has_errors = len(errors) > 0

                # Display diagnostics
                try:
                    html = _format_diagnostics_html(diagnostics, source_lines)
                    if html:
                        display(HTML(html))
                except Exception:
                    # Fallback to plain text (terminal, non-notebook)
                    print(_format_diagnostics_text(diagnostics))

                if has_errors and not no_check:
                    return  # Stop on errors

        if check_only:
            if not has_errors and not no_check:
                try:
                    display(HTML(
                        '<div style="color: #89d185; font-family: monospace; '
                        'font-size: 13px;">\u2714 All checks passed</div>'
                    ))
                except Exception:
                    print("  OK — all checks passed")
            return

        # Transpile
        code = dx_lang.transpile(cell, target)

        if show_code:
            print(code)

        # Execute in the user's namespace
        exec(compile(code, "<dx-cell>", "exec"), self.shell.user_ns)
