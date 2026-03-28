// dx playground — main logic (ES module)

// CodeMirror 6 imports from esm.sh CDN
import { EditorState } from "https://esm.sh/@codemirror/state@6";
import { EditorView, keymap, lineNumbers, highlightActiveLine, highlightSpecialChars } from "https://esm.sh/@codemirror/view@6";
import { defaultKeymap, history, historyKeymap } from "https://esm.sh/@codemirror/commands@6";
import { syntaxHighlighting, defaultHighlightStyle, bracketMatching } from "https://esm.sh/@codemirror/language@6";
import { python } from "https://esm.sh/@codemirror/lang-python@6";
import { linter, lintGutter } from "https://esm.sh/@codemirror/lint@6";
import { oneDark } from "https://esm.sh/@codemirror/theme-one-dark@6";

// ── State ──────────────────────────────────────────────────────────────

let wasmReady = false;
let transpileFn = null;
let checkOnlyFn = null;
let pyodide = null;
let pyodideLoading = false;

const DEFAULT_DX_SOURCE = `import numpy as np

class Net:
    w1: Tensor[128, 784] = None
    b1: Tensor[128] = None
    w2: Tensor[10, 128] = None
    b2: Tensor[10] = None

def relu(x):
    return x * (x > 0)

def forward(net: Net, x: Tensor[784]):
    h = relu(net.w1 @ x + net.b1)
    return net.w2 @ h + net.b2

def loss_fn(net, x, label):
    scores = forward(net, x)
    return -np.log(np.exp(scores[label]) / np.sum(np.exp(scores)))

def train_step(net, x, label, lr):
    grads = d loss_fn(net, x, label) / d net
    return net - lr * grads
`;

// ── WASM init ──────────────────────────────────────────────────────────

async function initWasm() {
    try {
        const mod = await import("./pkg/dx_wasm.js");
        await mod.default();
        transpileFn = mod.transpile;
        checkOnlyFn = mod.check_only;
        wasmReady = true;
        updateStatus("wasm loaded");
        // Trigger initial transpile
        scheduleTranspile();
    } catch (e) {
        console.warn("WASM module not available:", e.message);
        updateStatus("wasm not loaded — editors only");
    }
}

// ── Pyodide init ───────────────────────────────────────────────────────

async function loadPyodide_() {
    if (pyodide) return pyodide;
    if (pyodideLoading) {
        // Wait for the existing load
        while (!pyodide) {
            await new Promise((r) => setTimeout(r, 100));
        }
        return pyodide;
    }
    pyodideLoading = true;
    appendOutput("Loading Pyodide...\n", "info");
    try {
        pyodide = await globalThis.loadPyodide();
        appendOutput("Pyodide ready.\n", "info");
    } catch (e) {
        appendOutput("Failed to load Pyodide: " + e.message + "\n", "stderr");
        pyodideLoading = false;
        throw e;
    }
    return pyodide;
}

// ── Diagnostics linter ─────────────────────────────────────────────────

let currentDiagnostics = [];

function dxLinter(view) {
    return currentDiagnostics.map((d) => {
        const lineNum = Math.max(1, Math.min((d.line || 0) + 1, view.state.doc.lines));
        const line = view.state.doc.line(lineNum);
        const col = Math.min(d.col || 0, line.length);
        const from = line.from + col;
        const to = Math.min(from + 1, line.to);
        return {
            from,
            to,
            message: d.message || "unknown error",
            severity: d.severity === "warning" ? "warning" : "error",
        };
    });
}

// Force a lint refresh by reconfiguring the linter
function refreshLint() {
    if (!dxEditorView) return;
    dxEditorView.dispatch({
        effects: lintRefreshEffect,
    });
}

// ── Editors ────────────────────────────────────────────────────────────

let dxEditorView = null;
let pyEditorView = null;
let lintRefreshEffect = null;

function createEditors() {
    const dxLinterExt = linter(dxLinter);

    // dx source editor (editable)
    const dxState = EditorState.create({
        doc: DEFAULT_DX_SOURCE,
        extensions: [
            lineNumbers(),
            highlightActiveLine(),
            highlightSpecialChars(),
            history(),
            bracketMatching(),
            syntaxHighlighting(defaultHighlightStyle, { fallback: true }),
            python(),
            oneDark,
            keymap.of([...defaultKeymap, ...historyKeymap]),
            lintGutter(),
            dxLinterExt,
            EditorView.updateListener.of((update) => {
                if (update.docChanged) {
                    scheduleTranspile();
                }
            }),
        ],
    });

    dxEditorView = new EditorView({
        state: dxState,
        parent: document.getElementById("editor-dx"),
    });

    // Python output editor (read-only)
    const pyState = EditorState.create({
        doc: "",
        extensions: [
            lineNumbers(),
            highlightSpecialChars(),
            syntaxHighlighting(defaultHighlightStyle, { fallback: true }),
            python(),
            oneDark,
            EditorState.readOnly.of(true),
            EditorView.editable.of(false),
        ],
    });

    pyEditorView = new EditorView({
        state: pyState,
        parent: document.getElementById("editor-py"),
    });
}

// ── Transpile logic ────────────────────────────────────────────────────

let transpileTimer = null;

function scheduleTranspile() {
    if (transpileTimer) clearTimeout(transpileTimer);
    transpileTimer = setTimeout(doTranspile, 300);
}

function doTranspile() {
    if (!wasmReady || !transpileFn) return;

    const source = dxEditorView.state.doc.toString();
    const target = document.getElementById("target-select").value;

    try {
        const result = transpileFn(source, target);
        const code = result.code || "";
        const diagnostics = result.diagnostics || [];

        // Update Python editor
        pyEditorView.dispatch({
            changes: {
                from: 0,
                to: pyEditorView.state.doc.length,
                insert: code,
            },
        });

        // Update diagnostics
        currentDiagnostics = diagnostics;

        // Force lint refresh by replacing the linter extension
        // (EditorView.dispatch with reconfigure is needed since
        //  the linter callback captures currentDiagnostics by closure)
        dxEditorView.dispatch({
            effects: [],
        });
        // Trigger a re-lint by requesting it
        // The linter polls periodically, but we can force via a no-op edit
        // Actually, since we capture currentDiagnostics by reference, the next
        // lint poll will pick them up. We just need the view to know to re-lint.
        // Force it by dispatching a state effect:
        const pos = dxEditorView.state.selection.main.head;
        dxEditorView.dispatch({ selection: { anchor: pos } });

        // Update status
        const errors = diagnostics.filter((d) => d.severity === "error").length;
        const warnings = diagnostics.filter((d) => d.severity === "warning").length;
        updateStatusCounts(errors, warnings);
    } catch (e) {
        console.error("Transpile error:", e);
        updateStatus("transpile error: " + e.message);
    }
}

// ── Run button ─────────────────────────────────────────────────────────

async function runCode() {
    const btn = document.getElementById("btn-run");
    btn.disabled = true;
    clearOutput();

    const code = pyEditorView.state.doc.toString();
    if (!code.trim()) {
        appendOutput("No code to run.\n", "info");
        btn.disabled = false;
        return;
    }

    try {
        const py = await loadPyodide_();

        // Auto-install packages detected in the generated code
        const imports = detectImports(code);
        if (imports.length > 0) {
            appendOutput(`Installing ${imports.join(", ")}...\n`, "info");
            await py.loadPackage(imports);
        }

        // Redirect stdout/stderr
        py.runPython(`
import sys, io
__stdout_capture = io.StringIO()
__stderr_capture = io.StringIO()
sys.stdout = __stdout_capture
sys.stderr = __stderr_capture
`);

        try {
            py.runPython(code);
        } catch (e) {
            // Python execution error
            appendOutput(e.message + "\n", "stderr");
        }

        const stdout = py.runPython("__stdout_capture.getvalue()");
        const stderr = py.runPython("__stderr_capture.getvalue()");

        // Restore
        py.runPython("sys.stdout = sys.__stdout__; sys.stderr = sys.__stderr__");

        if (stdout) appendOutput(stdout);
        if (stderr) appendOutput(stderr, "stderr");
        if (!stdout && !stderr) appendOutput("(no output)\n", "info");
    } catch (e) {
        appendOutput("Error: " + e.message + "\n", "stderr");
    } finally {
        btn.disabled = false;
    }
}

// ── Import detection ──────────────────────────────────────────────────

const PYODIDE_PACKAGES = new Set([
    "numpy", "scipy", "matplotlib", "pandas", "scikit-learn",
    "sympy", "networkx", "pillow", "micropip",
]);

function detectImports(code) {
    const found = new Set();
    for (const line of code.split("\n")) {
        const m1 = line.match(/^\s*import\s+(\w+)/);
        const m2 = line.match(/^\s*from\s+(\w+)/);
        const name = (m1 && m1[1]) || (m2 && m2[1]);
        if (name && PYODIDE_PACKAGES.has(name)) {
            found.add(name);
        }
    }
    return [...found];
}

// ── Output helpers ─────────────────────────────────────────────────────

function clearOutput() {
    document.getElementById("output").innerHTML = "";
}

function appendOutput(text, cls) {
    const el = document.getElementById("output");
    if (cls) {
        const span = document.createElement("span");
        span.className = cls;
        span.textContent = text;
        el.appendChild(span);
    } else {
        el.appendChild(document.createTextNode(text));
    }
    el.scrollTop = el.scrollHeight;
}

function updateStatus(text) {
    document.getElementById("status-bar").textContent = text;
}

function updateStatusCounts(errors, warnings) {
    const bar = document.getElementById("status-bar");
    bar.innerHTML = "";
    if (errors === 0 && warnings === 0) {
        bar.textContent = "no issues";
        return;
    }
    if (errors > 0) {
        const span = document.createElement("span");
        span.className = "errors";
        span.textContent = errors + " error" + (errors !== 1 ? "s" : "");
        bar.appendChild(span);
    }
    if (errors > 0 && warnings > 0) {
        bar.appendChild(document.createTextNode(", "));
    }
    if (warnings > 0) {
        const span = document.createElement("span");
        span.className = "warnings";
        span.textContent = warnings + " warning" + (warnings !== 1 ? "s" : "");
        bar.appendChild(span);
    }
}

// ── Event bindings ─────────────────────────────────────────────────────

document.getElementById("btn-run").addEventListener("click", runCode);

document.getElementById("target-select").addEventListener("change", () => {
    scheduleTranspile();
});

// ── Init ───────────────────────────────────────────────────────────────

createEditors();
initWasm();
