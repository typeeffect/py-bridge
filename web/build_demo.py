#!/usr/bin/env python3
"""Build the MNIST live demo for dx-04.

Usage:
    python3 web/build_demo.py

Produces:
    web/mnist_demo.html — self-contained HTML with:
      - dx source code (Python superset) with syntax highlighting
      - WASM transpiler (dx→Python with AD runtime, shown in tab)
      - Pyodide Web Worker (runs the transpiled Python with numpy)
      - Base64-encoded MNIST subset
      - Live training visualization, loss curve, draw-to-predict
"""

import base64
import gzip
import struct
import os

SCRIPT_DIR = os.path.dirname(os.path.abspath(__file__))
DATA_DIR = os.path.join(os.path.dirname(os.path.dirname(SCRIPT_DIR)), 'data', 'mnist')

TRAIN_N = 60000
TEST_N = 10000


def read_idx_images(path, max_n=None):
    opener = gzip.open if path.endswith('.gz') else open
    with opener(path, 'rb') as f:
        magic, n, rows, cols = struct.unpack('>IIII', f.read(16))
        if max_n:
            n = min(n, max_n)
        data = f.read(n * rows * cols)
    return n, data[:n * rows * cols]


def read_idx_labels(path, max_n=None):
    opener = gzip.open if path.endswith('.gz') else open
    with opener(path, 'rb') as f:
        magic, n = struct.unpack('>II', f.read(8))
        if max_n:
            n = min(n, max_n)
        data = f.read(n)
    return n, data[:n]


def main():
    train_img_path = os.path.join(DATA_DIR, 'train-images-idx3-ubyte.gz')
    train_lbl_path = os.path.join(DATA_DIR, 'train-labels-idx1-ubyte.gz')
    test_img_path = os.path.join(DATA_DIR, 't10k-images-idx3-ubyte.gz')
    test_lbl_path = os.path.join(DATA_DIR, 't10k-labels-idx1-ubyte.gz')

    # Try uncompressed if gz not found
    if not os.path.exists(train_img_path):
        train_img_path = train_img_path[:-3]
        train_lbl_path = train_lbl_path[:-3]
        test_img_path = test_img_path[:-3]
        test_lbl_path = test_lbl_path[:-3]

    train_n, train_img = read_idx_images(train_img_path, TRAIN_N)
    _, train_lbl = read_idx_labels(train_lbl_path, TRAIN_N)
    test_n, test_img = read_idx_images(test_img_path, TEST_N)
    _, test_lbl = read_idx_labels(test_lbl_path, TEST_N)

    train_img_b64 = base64.b64encode(train_img).decode('ascii')
    train_lbl_b64 = base64.b64encode(train_lbl).decode('ascii')
    test_img_b64 = base64.b64encode(test_img).decode('ascii')
    test_lbl_b64 = base64.b64encode(test_lbl).decode('ascii')

    html = HTML_TEMPLATE
    html = html.replace('__TRAIN_IMAGES_B64__', train_img_b64)
    html = html.replace('__TRAIN_LABELS_B64__', train_lbl_b64)
    html = html.replace('__TEST_IMAGES_B64__', test_img_b64)
    html = html.replace('__TEST_LABELS_B64__', test_lbl_b64)
    html = html.replace('__TRAIN_N__', str(train_n))
    html = html.replace('__TEST_N__', str(test_n))

    out_path = os.path.join(SCRIPT_DIR, 'mnist_demo.html')
    with open(out_path, 'w') as f:
        f.write(html)
    size_mb = len(html) / (1024 * 1024)
    print(f'Written {out_path} ({size_mb:.1f} MB)')
    print(f'  Train: {train_n} images, Test: {test_n} images')


HTML_TEMPLATE = r'''<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="UTF-8">
<meta name="viewport" content="width=device-width, initial-scale=1.0">
<title>dx &mdash; MNIST live demo</title>
<style>
*, *::before, *::after { box-sizing: border-box; margin: 0; padding: 0; }
body {
    font-family: 'Inter', -apple-system, BlinkMacSystemFont, 'Segoe UI', sans-serif;
    background: #0d1117; color: #c9d1d9;
    min-height: 100vh;
}
header {
    display: flex; align-items: center; justify-content: space-between;
    padding: 8px 16px; border-bottom: 1px solid #21262d;
    background: #161b22;
}
header h1 { font-size: 15px; font-weight: 700; color: #58a6ff; }
header .controls { display: flex; gap: 8px; align-items: center; }
header .badge {
    font-size: 11px; padding: 2px 8px; border-radius: 10px;
    background: #1f6feb33; color: #58a6ff; font-weight: 600;
}
button {
    background: #238636; color: #fff; border: none; border-radius: 6px;
    padding: 7px 20px; font-size: 13px; font-weight: 600; cursor: pointer;
    transition: background 0.15s;
}
button:hover { background: #2ea043; }
button:disabled { background: #21262d; color: #8b949e; cursor: not-allowed; }
button.btn-secondary {
    background: #21262d; color: #c9d1d9; border: 1px solid #30363d;
    padding: 5px 14px; font-size: 12px;
}
button.btn-secondary:hover { background: #30363d; }
main {
    display: grid; grid-template-columns: 1fr 1fr;
    height: calc(100vh - 41px);
}
@media (max-width: 960px) {
    main { grid-template-columns: 1fr; }
    .code-panel { max-height: 35vh; }
}
.code-panel {
    border-right: 1px solid #21262d; overflow: hidden; padding: 0;
    background: #0d1117; display: flex; flex-direction: column;
}
.panel-tabs {
    display: flex; border-bottom: 1px solid #21262d; background: #161b22;
}
.panel-tab {
    padding: 6px 16px; font-size: 12px; cursor: pointer;
    border-bottom: 2px solid transparent; color: #8b949e;
    transition: color 0.15s;
}
.panel-tab:hover { color: #c9d1d9; }
.panel-tab.active { color: #c9d1d9; border-bottom-color: #58a6ff; }
.editor-wrap {
    position: relative; flex: 1; overflow: hidden;
}
.editor-wrap pre, .editor-wrap textarea {
    font-family: 'SF Mono', 'JetBrains Mono', 'Fira Code', 'Cascadia Code', 'Menlo', 'Consolas', monospace;
    font-size: 13px; line-height: 1.5; padding: 12px 16px;
    tab-size: 4; margin: 0; border: none; outline: none;
    white-space: pre; overflow: auto;
    position: absolute; top: 0; left: 0; width: 100%; height: 100%;
}
.editor-highlight {
    background: #0d1117; color: #c9d1d9; pointer-events: none; z-index: 0;
}
.editor-textarea {
    background: transparent; color: transparent; caret-color: #c9d1d9;
    z-index: 1; resize: none; -webkit-text-fill-color: transparent;
}
.py-output {
    font-family: 'SF Mono', 'JetBrains Mono', monospace;
    font-size: 12px; line-height: 1.5; color: #7ee787;
    padding: 12px 16px; overflow: auto; white-space: pre;
    position: absolute; top: 0; left: 0; width: 100%; height: 100%;
    background: #0d1117; display: none;
}
/* Syntax highlighting */
.kw { color: #ff7b72; }
.bi { color: #d2a8ff; }
.fn { color: #d2a8ff; }
.ty { color: #79c0ff; }
.num { color: #79c0ff; }
.str { color: #a5d6ff; }
.cm { color: #8b949e; font-style: italic; }
.op { color: #ff7b72; }
.dec { color: #ffa657; }

.viz-panel {
    padding: 16px; display: flex; flex-direction: column; gap: 12px;
    overflow: auto;
}
.stats-bar {
    display: flex; gap: 24px; padding: 8px 0; flex-wrap: wrap;
}
.stat .label { font-size: 11px; color: #8b949e; text-transform: uppercase; letter-spacing: 1px; }
.stat .value { font-size: 22px; font-weight: 700; color: #58a6ff; font-variant-numeric: tabular-nums; }
.draw-infer-row {
    display: grid; grid-template-columns: auto 1fr; gap: 16px; align-items: start;
}
.card {
    background: #161b22; border: 1px solid #21262d; border-radius: 8px;
    padding: 12px; display: flex; flex-direction: column; gap: 8px;
}
.card-title {
    font-size: 11px; color: #8b949e; text-transform: uppercase;
    letter-spacing: 1px;
}
.card-loss canvas { width: 100%; aspect-ratio: 3/1; display: block; background: #0d1117; border-radius: 4px; }
.prob-bars { display: flex; flex-direction: column; gap: 4px; width: 100%; }
.prob-row {
    display: flex; align-items: center; gap: 8px;
    font-family: 'SF Mono', 'JetBrains Mono', monospace; font-size: 13px;
}
.prob-digit { color: #8b949e; min-width: 16px; text-align: center; font-weight: 700; }
.prob-bar-bg {
    flex: 1; height: 22px; background: #21262d; border-radius: 4px;
    position: relative; overflow: hidden;
}
.prob-bar-fill {
    height: 100%; background: #30363d; border-radius: 4px;
    transition: width 0.15s, background 0.15s;
    min-width: 0;
}
.prob-bar-fill.predicted { background: #238636; }
.prob-bar-fill.predicted.wrong { background: #da3633; }
.prob-pct {
    min-width: 44px; text-align: right; color: #8b949e; font-size: 12px;
}
.predicted-digit {
    font-size: 64px; font-weight: 800; color: #238636;
    text-align: center; line-height: 1; min-height: 80px;
    display: flex; align-items: center; justify-content: center;
    font-family: 'SF Mono', 'JetBrains Mono', monospace;
}
.console-out {
    font-family: 'SF Mono', 'JetBrains Mono', monospace;
    font-size: 11px; line-height: 1.5; color: #8b949e;
    max-height: 180px; overflow-y: auto; white-space: pre;
    padding: 8px; background: #0d1117; border-radius: 4px;
    border: 1px solid #21262d;
}
@keyframes pulse { 0%,100% { opacity: 1; } 50% { opacity: 0.5; } }
.pulsing { animation: pulse 1.5s ease-in-out infinite; }
</style>
</head>
<body>

<header>
    <h1>dx &mdash; MNIST live</h1>
    <div class="controls">
        <span class="badge">Pyodide + WASM transpiler</span>
        <button id="btn-train" disabled>Train</button>
        <button id="btn-stop" disabled style="background:#da3633">Stop</button>
    </div>
</header>

<main>
    <section class="code-panel">
        <div class="panel-tabs">
            <div class="panel-tab active" id="tab-dx">dx source</div>
            <div class="panel-tab" id="tab-py">transpiled python</div>
        </div>
        <div class="editor-wrap">
            <pre class="editor-highlight" id="editor-highlight"></pre>
            <textarea class="editor-textarea" id="source-editor" spellcheck="false"></textarea>
            <pre class="py-output" id="py-output"></pre>
        </div>
    </section>

    <section class="viz-panel">
        <div class="stats-bar">
            <div class="stat">
                <div class="label">Epoch</div>
                <div class="value" id="stat-epoch">&mdash;</div>
            </div>
            <div class="stat">
                <div class="label">Loss</div>
                <div class="value" id="stat-loss">&mdash;</div>
            </div>
            <div class="stat">
                <div class="label">Accuracy</div>
                <div class="value" id="stat-acc">&mdash;</div>
            </div>
            <div class="stat">
                <div class="label">Samples seen</div>
                <div class="value" id="stat-samples">&mdash;</div>
            </div>
            <div class="stat">
                <div class="label">Train / Test</div>
                <div class="value" id="stat-data">&mdash;</div>
            </div>
            <div class="stat">
                <div class="label">Pipeline</div>
                <div class="value" id="stat-pipeline" style="font-size:13px;color:#8b949e">dx &rarr; WASM &rarr; Python &rarr; Pyodide</div>
            </div>
            <div class="stat">
                <div class="label">Status</div>
                <div class="value" id="stat-status" style="color:#8b949e">Loading...</div>
            </div>
        </div>

        <div class="draw-infer-row">
            <div class="card" style="align-items:start;width:304px;">
                <div class="card-title">Draw a digit</div>
                <canvas id="cv-draw" width="280" height="280" style="width:280px;height:280px;border-radius:4px;background:#000;cursor:crosshair;touch-action:none;display:block;"></canvas>
                <div style="display:flex;gap:8px;">
                    <button class="btn-secondary" id="btn-predict">Predict</button>
                    <button class="btn-secondary" id="btn-clear">Clear</button>
                </div>
                <div class="card-title" style="margin-top:8px;">I drew:</div>
                <div id="digit-selector" style="display:flex;gap:4px;flex-wrap:wrap;"></div>
            </div>
            <div class="card" style="flex:1">
                <div class="card-title">Prediction</div>
                <div class="predicted-digit" id="predicted-digit">&mdash;</div>
                <div class="prob-bars" id="prob-bars"></div>
            </div>
        </div>

        <div class="card card-loss">
            <div class="card-title">Loss Curve</div>
            <canvas id="cv-loss"></canvas>
        </div>

        <div class="card">
            <div class="card-title">Console</div>
            <div class="console-out" id="console-out"></div>
        </div>
    </section>
</main>

<!-- ================================================================ -->
<!-- PYODIDE WEB WORKER (runs the transpiled Python)                  -->
<!-- ================================================================ -->
<script id="worker-script" type="text/worker">
importScripts("https://cdn.jsdelivr.net/pyodide/v0.26.4/full/pyodide.js");

var pyodide = null;

self.onmessage = async function(e) {
    var msg = e.data;

    if (msg.type === "init") {
        self.postMessage({type: "status", text: "Loading Pyodide..."});
        try {
            pyodide = await loadPyodide();
            self.postMessage({type: "status", text: "Loading numpy..."});
            await pyodide.loadPackage("numpy");
            self.postMessage({type: "ready"});
        } catch (err) {
            self.postMessage({type: "error", text: "Failed to load Pyodide: " + err.message});
        }
    }

    if (msg.type === "setup_data") {
        // Inject MNIST data as numpy arrays
        pyodide.globals.set("_b64_train_img", msg.b64_train_img);
        pyodide.globals.set("_b64_train_lbl", msg.b64_train_lbl);
        pyodide.globals.set("_b64_test_img", msg.b64_test_img);
        pyodide.globals.set("_b64_test_lbl", msg.b64_test_lbl);

        pyodide.runPython(
            "import numpy as np, base64\n" +
            "train_x = np.frombuffer(base64.b64decode(str(_b64_train_img)), dtype=np.uint8).reshape(-1, 784).astype(np.float64) / 255.0\n" +
            "train_y = np.frombuffer(base64.b64decode(str(_b64_train_lbl)), dtype=np.uint8).astype(int)\n" +
            "test_x = np.frombuffer(base64.b64decode(str(_b64_test_img)), dtype=np.uint8).reshape(-1, 784).astype(np.float64) / 255.0\n" +
            "test_y = np.frombuffer(base64.b64decode(str(_b64_test_lbl)), dtype=np.uint8).astype(int)\n"
        );
        self.postMessage({type: "data_ready",
            train_n: pyodide.runPython("len(train_x)"),
            test_n: pyodide.runPython("len(test_x)")
        });
    }

    if (msg.type === "run") {
        // Patch print to post messages back + send weights periodically
        pyodide.runPython(
            "import builtins as _bi, io as _io, json as _jin\n" +
            "from js import postMessage as _pm\n" +
            "_op = _bi.print\n" +
            "def _dx_print(*args, **kwargs):\n" +
            "    buf = _io.StringIO()\n" +
            "    _op(*args, file=buf, **kwargs)\n" +
            "    txt = buf.getvalue().rstrip()\n" +
            "    if not txt: return\n" +
            "    _pm(_jin.dumps({'type': 'log', 'text': txt}))\n" +
            "    _send_w = False\n" +
            "    if txt.startswith('progress '):\n" +
            "        try:\n" +
            "            _n = int(txt.split()[1])\n" +
            "            _send_w = True\n" +
            "        except: pass\n" +
            "    elif 'epoch' in txt:\n" +
            "        _send_w = True\n" +
            "    if _send_w:\n" +
            "        try:\n" +
            "            _pm(_jin.dumps({'type': 'weights',\n" +
            "                'w1': net.w1.flatten().tolist(),\n" +
            "                'b1': net.b1.tolist(),\n" +
            "                'w2': net.w2.flatten().tolist(),\n" +
            "                'b2': net.b2.tolist()}))\n" +
            "        except: pass\n" +
            "_bi.print = _dx_print\n"
        );

        self.postMessage({type: "training_start"});
        try {
            pyodide.runPython(msg.code);
        } catch (err) {
            self.postMessage({type: "error", text: err.message});
            return;
        }
        // Training done — extract weights for JS-side prediction
        var weights = null;
        try {
            var weightsJson = pyodide.runPython(
                "import json as _wj\n" +
                "_wj.dumps({'w1': net.w1.flatten().tolist(), 'b1': net.b1.tolist(), 'w2': net.w2.flatten().tolist(), 'b2': net.b2.tolist()})\n"
            );
            weights = JSON.parse(weightsJson);
        } catch (err) {
            self.postMessage({type: "log", text: "[weights] extraction failed: " + String(err)});
        }
        self.postMessage({type: "done", weights: weights});
    }
};
</script>

<script>
// ================================================================
// DX SOURCE CODE — real MNIST classifier in dx (Python superset)
// ================================================================
const DX_SOURCE = `import numpy as np

# ── Network ──

class Net:
    w1: Tensor[128, 784] = None
    b1: Tensor[128] = None
    w2: Tensor[10, 128] = None
    b2: Tensor[10] = None

def relu(x):
    return x * (x > 0)

def forward(net, x):
    h = relu(net.w1 @ x + net.b1)
    return net.w2 @ h + net.b2

def softmax(x):
    e = np.exp(x - np.max(x))
    return e / np.sum(e)

def loss(net, x, label):
    logits = forward(net, x)
    probs = softmax(logits)
    return -np.log(probs[label] + 1e-12)

# ── Init ──
# train_x, train_y, test_x, test_y loaded from MNIST

np.random.seed(42)
net = Net(
    w1=np.random.randn(128, 784) * 0.05,
    b1=np.zeros(128),
    w2=np.random.randn(10, 128) * 0.05,
    b2=np.zeros(10)
)
lr = 0.01

# ── Training with automatic differentiation ──

samples_seen = 0
for epoch in range(50):
    perm = np.random.permutation(len(train_x))
    for idx in perm:
        grads = d loss(net, train_x[idx], int(train_y[idx])) / d net
        net = net - lr * grads
        samples_seen = samples_seen + 1
        if samples_seen % 1000 == 0:
            print("progress", samples_seen)

    correct = 0
    total_loss = 0.0
    for j in range(len(test_x)):
        total_loss = total_loss + loss(net, test_x[j], int(test_y[j]))
        logits = forward(net, test_x[j])
        if np.argmax(logits) == int(test_y[j]):
            correct = correct + 1
    avg = round(total_loss / len(test_x), 4)
    acc = round(correct / len(test_x) * 100, 1)
    print("epoch", epoch, "loss", avg, "acc", acc, "samples", samples_seen)

print("done")`;

// ================================================================
// MNIST DATA (base64 — injected by build_demo.py)
// ================================================================
const N_TRAIN = __TRAIN_N__;
const N_TEST = __TEST_N__;
const B64_TRAIN_IMG = "__TRAIN_IMAGES_B64__";
const B64_TRAIN_LBL = "__TRAIN_LABELS_B64__";
const B64_TEST_IMG = "__TEST_IMAGES_B64__";
const B64_TEST_LBL = "__TEST_LABELS_B64__";

// ================================================================
// SYNTAX HIGHLIGHTING
// ================================================================
function highlightDx(code) {
    let h = code.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;');
    // Replace outside of existing <span> tags only
    function replaceOutsideTags(s, re, repl) {
        return s.replace(/(<span[^>]*>.*?<\/span>)|./gs, function(m, tag) {
            return tag ? tag : m;
        }).length ? s.split(/(<span[^>]*>.*?<\/span>)/g).map(function(part, i) {
            return i % 2 === 0 ? part.replace(re, repl) : part;
        }).join('') : s.replace(re, repl);
    }
    return h.split('\n').map(line => {
        const cmIdx = line.indexOf('#');
        let cp = cmIdx >= 0 ? line.slice(0, cmIdx) : line;
        let cm = cmIdx >= 0 ? '<span class="cm">' + line.slice(cmIdx) + '</span>' : '';
        // Strings first (creates spans)
        cp = cp.replace(/(f?"(?:[^"\\]|\\.)*?")/g, '<span class="str">$1</span>');
        // All subsequent replacements skip inside existing spans
        cp = replaceOutsideTags(cp, /\b(import|from|class|def|for|if|in|return|else|elif|and|or|not|while|break|continue|pass|with|as|try|except|raise|yield|lambda|assert|global|nonlocal)\b/g, '<span class="kw">$1</span>');
        cp = replaceOutsideTags(cp, /\b(Tensor|int|float|str|bool|list|dict|tuple|None|True|False)\b/g, '<span class="ty">$1</span>');
        cp = replaceOutsideTags(cp, /\b(np|numpy)\b/g, '<span class="bi">$1</span>');
        cp = replaceOutsideTags(cp, /\b(relu|softmax|sigmoid|gelu|forward|loss|print|range|len)\b/g, '<span class="fn">$1</span>');
        cp = replaceOutsideTags(cp, /\b(d\s+\w+\([^)]*\)\s*\/\s*d\s+\w+)/g, '<span class="dec">$1</span>');
        cp = replaceOutsideTags(cp, /\b(\d+\.?\d*(?:e[+-]?\d+)?)\b/g, '<span class="num">$1</span>');
        cp = replaceOutsideTags(cp, /(@)/g, '<span class="op">$1</span>');
        return cp + cm;
    }).join('\n');
}

function syncHighlight() {
    const ta = document.getElementById('source-editor');
    const pre = document.getElementById('editor-highlight');
    pre.innerHTML = highlightDx(ta.value) + '\n';
    scheduleTranspile();
}

function syncScroll() {
    const ta = document.getElementById('source-editor');
    const pre = document.getElementById('editor-highlight');
    pre.scrollTop = ta.scrollTop;
    pre.scrollLeft = ta.scrollLeft;
}

// ================================================================
// WASM TRANSPILER (dx → Python, shown in "transpiled python" tab)
// ================================================================
let transpileFn = null;
let lastTranspiledCode = null;

async function initWasm() {
    try {
        const mod = await import("./pkg/dx_wasm.js");
        await mod.default();
        transpileFn = mod.transpile;
        logLine("[wasm] transpiler loaded");
        doTranspile();
    } catch (e) {
        logLine("[wasm] not available: " + e.message);
    }
}

let transpileTimer = null;
function scheduleTranspile() {
    if (transpileTimer) clearTimeout(transpileTimer);
    transpileTimer = setTimeout(doTranspile, 300);
}

function doTranspile() {
    if (!transpileFn) return;
    const source = document.getElementById('source-editor').value;
    try {
        const result = transpileFn(source, "python");
        lastTranspiledCode = result.code || "";
        document.getElementById('py-output').textContent = lastTranspiledCode;
    } catch (e) {
        lastTranspiledCode = null;
        document.getElementById('py-output').textContent = "// transpile error: " + e.message;
    }
}

// ================================================================
// PANEL TABS
// ================================================================
function initTabs() {
    const tabDx = document.getElementById('tab-dx');
    const tabPy = document.getElementById('tab-py');
    const editor = document.getElementById('source-editor');
    const highlight = document.getElementById('editor-highlight');
    const pyOut = document.getElementById('py-output');

    tabDx.addEventListener('click', () => {
        tabDx.classList.add('active'); tabPy.classList.remove('active');
        editor.style.display = ''; highlight.style.display = '';
        pyOut.style.display = 'none';
    });
    tabPy.addEventListener('click', () => {
        tabPy.classList.add('active'); tabDx.classList.remove('active');
        editor.style.display = 'none'; highlight.style.display = 'none';
        pyOut.style.display = 'block';
        doTranspile();
    });
}

// ================================================================
// WEB WORKER (Pyodide — runs the transpiled Python)
// ================================================================
let worker = null;
let workerReady = false;
let training = false;
let modelReady = false;
let trainedWeights = null;

function initWorker() {
    const workerCode = document.getElementById('worker-script').textContent;
    const blob = new Blob([workerCode], {type: 'application/javascript'});
    worker = new Worker(URL.createObjectURL(blob));

    worker.onmessage = function(e) {
        let msg;
        if (typeof e.data === 'string') {
            try { msg = JSON.parse(e.data); } catch { msg = {type: 'raw', text: e.data}; }
        } else {
            msg = e.data;
        }
        handleWorkerMessage(msg);
    };

    worker.onerror = function(e) {
        logLine("[worker] error: " + e.message);
        setStatus("Error", "#da3633");
    };

    // Start loading Pyodide
    worker.postMessage({type: 'init'});
}

function handleWorkerMessage(msg) {
    switch (msg.type) {
        case 'status':
            setStatus(msg.text, '#eab308');
            logLine("[worker] " + msg.text);
            break;
        case 'ready':
            logLine("[worker] Pyodide + numpy ready");
            // Now inject MNIST data
            setStatus("Loading data...", '#eab308');
            worker.postMessage({
                type: 'setup_data',
                b64_train_img: B64_TRAIN_IMG,
                b64_train_lbl: B64_TRAIN_LBL,
                b64_test_img: B64_TEST_IMG,
                b64_test_lbl: B64_TEST_LBL
            });
            break;
        case 'data_ready':
            workerReady = true;
            document.getElementById('btn-train').disabled = false;
            document.getElementById('stat-data').textContent = msg.train_n + ' / ' + msg.test_n;
            setStatus("Ready", '#8b949e');
            logLine("[worker] MNIST loaded: " + msg.train_n + " train, " + msg.test_n + " test");
            logLine("Ready. Click Train to transpile dx and run with Pyodide.");
            break;
        case 'training_start':
            setStatus("Training...", '#eab308');
            document.getElementById('stat-status').classList.add('pulsing');
            document.getElementById('btn-stop').disabled = false;
            break;
        case 'log':
            handleTrainingLog(msg.text);
            break;
        case 'done':
            training = false;
            modelReady = true;
            if (msg.weights) {
                trainedWeights = msg.weights;
                logLine("[predict] live JS prediction enabled — draw a digit!");
            } else {
                logLine("[weights] NOT received — prediction disabled");
            }
            document.getElementById('btn-train').textContent = 'Train';
            document.getElementById('btn-train').disabled = false;
            document.getElementById('btn-stop').disabled = true;
            document.getElementById('stat-status').classList.remove('pulsing');
            setStatus("Done", '#22c55e');
            logLine("\nTraining complete.");
            break;
        case 'error':
            training = false;
            document.getElementById('btn-train').textContent = 'Train';
            document.getElementById('btn-train').disabled = false;
            document.getElementById('btn-stop').disabled = true;
            document.getElementById('stat-status').classList.remove('pulsing');
            setStatus("Error", '#da3633');
            logLine("[error] " + msg.text);
            break;
        case 'weights':
            trainedWeights = {w1: msg.w1, b1: msg.b1, w2: msg.w2, b2: msg.b2};
            modelReady = true;
            break;
    }
}

function handleTrainingLog(text) {
    // Parse progress: "progress 12000"
    const p = text.match(/^progress\s+(\d+)$/);
    if (p) {
        document.getElementById('stat-samples').textContent = parseInt(p[1]).toLocaleString();
        return; // don't spam console with progress lines
    }

    logLine(text);

    // Parse epoch: "epoch 3 loss 1.2345 acc 45.6 samples 180000"
    const m = text.match(/epoch\s+(\d+)\s+loss\s+([\d.]+)\s+acc\s+([\d.]+)\s+samples\s+(\d+)/);
    if (m) {
        const ep = parseInt(m[1]);
        const loss = parseFloat(m[2]);
        const acc = parseFloat(m[3]);
        const samples = parseInt(m[4]);
        document.getElementById('stat-epoch').textContent = ep;
        document.getElementById('stat-loss').textContent = loss.toFixed(4);
        document.getElementById('stat-acc').textContent = acc + '%';
        document.getElementById('stat-samples').textContent = samples.toLocaleString();
        epochLosses.push(loss);
        epochAccs.push(acc);
        drawLossCurve();
    }
}

// ================================================================
// TRAINING
// ================================================================
let epochLosses = [];
let epochAccs = [];

function stopTraining() {
    if (!training) return;
    // Terminate worker and re-init
    worker.terminate();
    training = false;
    document.getElementById('btn-train').textContent = 'Train';
    document.getElementById('btn-train').disabled = true;
    document.getElementById('btn-stop').disabled = true;
    document.getElementById('stat-status').classList.remove('pulsing');
    setStatus("Stopped", '#eab308');
    logLine("\n--- Training stopped ---");
    if (trainedWeights) {
        logLine("[predict] last weights available — draw a digit!");
    }
    // Re-init worker (need fresh Pyodide for next training)
    workerReady = false;
    initWorker();
}

function startTraining() {
    if (training || !workerReady) return;

    // Transpile first
    doTranspile();
    if (!lastTranspiledCode) {
        logLine("[error] Cannot transpile — WASM transpiler not loaded");
        return;
    }

    training = true;
    epochLosses = [];
    epochAccs = [];
    document.getElementById('stat-epoch').textContent = '0';
    document.getElementById('stat-loss').textContent = '\u2014';
    document.getElementById('stat-acc').textContent = '\u2014';
    document.getElementById('stat-samples').textContent = '\u2014';
    document.getElementById('btn-train').textContent = 'Training...';
    document.getElementById('btn-train').disabled = true;
    document.getElementById('btn-stop').disabled = false;
    clearPrediction();

    logLine("\n--- Transpiling dx \u2192 Python ---");
    logLine("[transpile] " + lastTranspiledCode.split('\n').length + " lines of Python generated");
    logLine("--- Running in Pyodide (numpy, reverse-mode AD) ---");

    worker.postMessage({type: 'run', code: lastTranspiledCode});
}

// ================================================================
// DRAWING CANVAS
// ================================================================
let drawing = false, lastX, lastY;
let trueLabel = null;

function setupDrawCanvas() {
    const cv = document.getElementById('cv-draw');
    const ctx = cv.getContext('2d');
    ctx.fillStyle = '#000';
    ctx.fillRect(0, 0, 280, 280);
    ctx.lineCap = 'round';
    ctx.lineJoin = 'round';
    ctx.strokeStyle = '#fff';
    ctx.lineWidth = 10;

    function getPos(e) {
        const rect = cv.getBoundingClientRect();
        const sx = 280 / rect.width, sy = 280 / rect.height;
        if (e.touches) return [(e.touches[0].clientX - rect.left) * sx, (e.touches[0].clientY - rect.top) * sy];
        return [(e.clientX - rect.left) * sx, (e.clientY - rect.top) * sy];
    }

    function startDraw(e) { e.preventDefault(); drawing = true; [lastX, lastY] = getPos(e); }
    function moveDraw(e) {
        if (!drawing) return; e.preventDefault();
        const [x, y] = getPos(e);
        ctx.beginPath(); ctx.moveTo(lastX, lastY); ctx.lineTo(x, y); ctx.stroke();
        lastX = x; lastY = y;
        runInference();
    }
    function endDraw() { if (!drawing) return; drawing = false; runInference(); }

    cv.addEventListener('mousedown', startDraw);
    cv.addEventListener('mousemove', moveDraw);
    cv.addEventListener('mouseup', endDraw);
    cv.addEventListener('mouseleave', endDraw);
    cv.addEventListener('touchstart', startDraw, { passive: false });
    cv.addEventListener('touchmove', moveDraw, { passive: false });
    cv.addEventListener('touchend', endDraw);

    document.getElementById('btn-predict').addEventListener('click', runInference);
    document.getElementById('btn-clear').addEventListener('click', () => {
        ctx.fillStyle = '#000'; ctx.fillRect(0, 0, 280, 280);
        ctx.strokeStyle = '#fff'; ctx.lineWidth = 10;
        ctx.lineCap = 'round'; ctx.lineJoin = 'round';
        clearPrediction();
    });
}

function downsampleCanvas() {
    const cv = document.getElementById('cv-draw');
    const ctx = cv.getContext('2d');
    const W = 280;
    const pixels = ctx.getImageData(0, 0, W, W).data;

    let minR = W, maxR = 0, minC = W, maxC = 0, found = false;
    for (let r = 0; r < W; r++) {
        for (let c = 0; c < W; c++) {
            if (pixels[(r * W + c) * 4] > 10) {
                if (r < minR) minR = r; if (r > maxR) maxR = r;
                if (c < minC) minC = c; if (c > maxC) maxC = c;
                found = true;
            }
        }
    }
    if (!found) return new Array(784).fill(0);

    const bw = maxR - minR + 1, bh = maxC - minC + 1;
    const fitPx = 200;
    const scale = fitPx / Math.max(bw, bh);
    const newW = Math.max(1, Math.round(bh * scale));
    const newH = Math.max(1, Math.round(bw * scale));

    const cropCv = document.createElement('canvas');
    cropCv.width = bh; cropCv.height = bw;
    cropCv.getContext('2d').putImageData(ctx.getImageData(minC, minR, bh, bw), 0, 0);

    const resCv = document.createElement('canvas');
    resCv.width = newW; resCv.height = newH;
    const resCtx = resCv.getContext('2d');
    resCtx.imageSmoothingEnabled = true;
    resCtx.imageSmoothingQuality = 'high';
    resCtx.drawImage(cropCv, 0, 0, newW, newH);
    const resized = resCtx.getImageData(0, 0, newW, newH).data;

    let massX = 0, massY = 0, totalMass = 0;
    for (let r = 0; r < newH; r++) {
        for (let c = 0; c < newW; c++) {
            const v = resized[(r * newW + c) * 4];
            massX += c * v; massY += r * v; totalMass += v;
        }
    }
    const comX = totalMass > 0 ? massX / totalMass : newW / 2;
    const comY = totalMass > 0 ? massY / totalMass : newH / 2;

    const placeCv = document.createElement('canvas');
    placeCv.width = W; placeCv.height = W;
    const placeCtx = placeCv.getContext('2d');
    placeCtx.drawImage(resCv, Math.round(140 - comX), Math.round(140 - comY));

    const placed = placeCtx.getImageData(0, 0, W, W).data;
    // Downsample 280x280 → 28x28 by averaging 10x10 blocks
    const raw = new Float64Array(784);
    for (let row = 0; row < 28; row++) {
        for (let col = 0; col < 28; col++) {
            let sum = 0;
            for (let dy = 0; dy < 10; dy++)
                for (let dx = 0; dx < 10; dx++)
                    sum += placed[((row * 10 + dy) * W + (col * 10 + dx)) * 4];
            raw[row * 28 + col] = sum / (100 * 255.0);
        }
    }
    // Gaussian blur (3x3, sigma~0.5) to match MNIST anti-aliasing
    const blurred = new Float64Array(784);
    const k = [1/16, 2/16, 1/16, 2/16, 4/16, 2/16, 1/16, 2/16, 1/16];
    for (let r = 0; r < 28; r++) {
        for (let c = 0; c < 28; c++) {
            let v = 0;
            for (let dr = -1; dr <= 1; dr++) {
                for (let dc = -1; dc <= 1; dc++) {
                    const rr = Math.min(27, Math.max(0, r + dr));
                    const cc = Math.min(27, Math.max(0, c + dc));
                    v += raw[rr * 28 + cc] * k[(dr + 1) * 3 + (dc + 1)];
                }
            }
            blurred[r * 28 + c] = v;
        }
    }
    return Array.from(blurred);
}

function jsForward(w, pixels) {
    // forward(net, x): h = relu(w1 @ x + b1), logits = w2 @ h + b2
    const h = new Float64Array(128);
    for (let i = 0; i < 128; i++) {
        let sum = w.b1[i];
        for (let j = 0; j < 784; j++) sum += w.w1[i * 784 + j] * pixels[j];
        h[i] = sum > 0 ? sum : 0; // relu
    }
    const logits = new Float64Array(10);
    for (let i = 0; i < 10; i++) {
        let sum = w.b2[i];
        for (let j = 0; j < 128; j++) sum += w.w2[i * 128 + j] * h[j];
        logits[i] = sum;
    }
    // softmax
    let maxL = -Infinity;
    for (let i = 0; i < 10; i++) if (logits[i] > maxL) maxL = logits[i];
    const probs = new Float64Array(10);
    let sumExp = 0;
    for (let i = 0; i < 10; i++) { probs[i] = Math.exp(logits[i] - maxL); sumExp += probs[i]; }
    for (let i = 0; i < 10; i++) probs[i] /= sumExp;
    return probs;
}

function runInference() {
    if (!trainedWeights) return;
    const pixels = downsampleCanvas();
    const probs = jsForward(trainedWeights, pixels);
    updateProbBars(Array.from(probs));
}

function clearPrediction() {
    document.getElementById('predicted-digit').textContent = '\u2014';
    document.getElementById('predicted-digit').style.color = '#8b949e';
    document.querySelectorAll('.prob-bar-fill').forEach(b => { b.style.width = '0%'; b.classList.remove('predicted', 'wrong'); });
    document.querySelectorAll('.prob-pct').forEach(p => { p.textContent = ''; });
    trueLabel = null;
    document.querySelectorAll('#digit-selector button').forEach(b => { b.style.background = '#21262d'; b.style.color = '#8b949e'; });
}

function updateProbBars(probs) {
    let maxIdx = 0;
    for (let i = 1; i < 10; i++) if (probs[i] > probs[maxIdx]) maxIdx = i;
    const wrong = trueLabel !== null && maxIdx !== trueLabel;
    document.getElementById('predicted-digit').textContent = maxIdx;
    document.getElementById('predicted-digit').style.color = wrong ? '#da3633' : '#238636';

    for (let i = 0; i < 10; i++) {
        const pct = (probs[i] * 100).toFixed(1);
        const fill = document.getElementById('bar-' + i);
        const pctEl = document.getElementById('pct-' + i);
        fill.style.width = (probs[i] * 100) + '%';
        pctEl.textContent = pct + '%';
        if (i === maxIdx) {
            fill.classList.add('predicted');
            if (wrong) fill.classList.add('wrong'); else fill.classList.remove('wrong');
        } else {
            fill.classList.remove('predicted', 'wrong');
        }
    }
}

// ================================================================
// PROBABILITY BARS + DIGIT SELECTOR
// ================================================================
function initProbBars() {
    const container = document.getElementById('prob-bars');
    container.innerHTML = '';
    for (let i = 0; i < 10; i++) {
        const row = document.createElement('div');
        row.className = 'prob-row';
        row.innerHTML =
            '<span class="prob-digit">' + i + '</span>' +
            '<div class="prob-bar-bg"><div class="prob-bar-fill" id="bar-' + i + '"></div></div>' +
            '<span class="prob-pct" id="pct-' + i + '"></span>';
        container.appendChild(row);
    }
}

function initDigitSelector() {
    const sel = document.getElementById('digit-selector');
    for (let i = 0; i < 10; i++) {
        const btn = document.createElement('button');
        btn.textContent = i;
        btn.style.cssText = 'width:28px;height:28px;padding:0;font-size:13px;font-weight:700;border-radius:4px;cursor:pointer;background:#21262d;color:#8b949e;border:1px solid #30363d;';
        btn.addEventListener('click', () => {
            trueLabel = i;
            sel.querySelectorAll('button').forEach(b => { b.style.background = '#21262d'; b.style.color = '#8b949e'; });
            btn.style.background = '#388bfd'; btn.style.color = '#fff';
            runInference();
        });
        sel.appendChild(btn);
    }
}

// ================================================================
// LOSS CURVE
// ================================================================
function setupCanvasDPR(canvas) {
    const dpr = window.devicePixelRatio || 1;
    const rect = canvas.getBoundingClientRect();
    canvas.width = Math.round(rect.width * dpr);
    canvas.height = Math.round(rect.height * dpr);
    const ctx = canvas.getContext('2d');
    ctx.scale(dpr, dpr);
    return { ctx: ctx, w: rect.width, h: rect.height };
}

function drawLossCurve() {
    const cvEl = document.getElementById('cv-loss');
    const r = setupCanvasDPR(cvEl);
    const ctx = r.ctx, w = r.w, h = r.h;
    const pad = { top: 16, right: 16, bottom: 28, left: 44 };
    const pw = w - pad.left - pad.right;
    const ph = h - pad.top - pad.bottom;

    ctx.clearRect(0, 0, w, h);

    if (epochLosses.length < 2) {
        ctx.fillStyle = '#8b949e'; ctx.font = '12px -apple-system, sans-serif';
        ctx.textAlign = 'center'; ctx.fillText('Waiting for training...', w / 2, h / 2);
        return;
    }

    const maxLoss = Math.max.apply(null, epochLosses) * 1.05;

    ctx.strokeStyle = '#21262d'; ctx.lineWidth = 1;
    for (let i = 0; i <= 4; i++) {
        const y = pad.top + (ph * i / 4);
        ctx.beginPath(); ctx.moveTo(pad.left, y); ctx.lineTo(pad.left + pw, y); ctx.stroke();
    }

    ctx.beginPath();
    for (let i = 0; i < epochLosses.length; i++) {
        const x = pad.left + (i / (epochLosses.length - 1)) * pw;
        const y = pad.top + (1 - epochLosses[i] / maxLoss) * ph;
        if (i === 0) ctx.moveTo(x, y); else ctx.lineTo(x, y);
    }
    ctx.strokeStyle = '#22c55e'; ctx.lineWidth = 2; ctx.stroke();

    ctx.lineTo(pad.left + pw, pad.top + ph);
    ctx.lineTo(pad.left, pad.top + ph);
    ctx.closePath();
    const grd = ctx.createLinearGradient(0, pad.top, 0, pad.top + ph);
    grd.addColorStop(0, 'rgba(34, 197, 94, 0.2)');
    grd.addColorStop(1, 'rgba(34, 197, 94, 0.0)');
    ctx.fillStyle = grd; ctx.fill();

    ctx.fillStyle = '#8b949e'; ctx.font = '10px -apple-system, sans-serif';
    ctx.textAlign = 'right';
    for (let i = 0; i <= 4; i++) {
        ctx.fillText((maxLoss * (1 - i / 4)).toFixed(2), pad.left - 6, pad.top + ph * i / 4 + 3);
    }
    ctx.textAlign = 'center'; ctx.fillText('epoch', w / 2, h - 4);
    ctx.textAlign = 'left'; ctx.fillText('0', pad.left, h - 10);
    ctx.textAlign = 'right';
    ctx.fillText(String(epochLosses.length - 1), pad.left + pw, h - 10);
}

// ================================================================
// LOGGING + STATUS
// ================================================================
let consoleLines = [];

function logLine(text) {
    consoleLines.push(text);
    if (consoleLines.length > 100) consoleLines.shift();
    const el = document.getElementById('console-out');
    el.textContent = consoleLines.join('\n');
    el.scrollTop = el.scrollHeight;
}

function setStatus(text, color) {
    const el = document.getElementById('stat-status');
    el.textContent = text;
    el.style.color = color;
}

// ================================================================
// INIT
// ================================================================
function init() {
    initProbBars();
    initDigitSelector();
    initTabs();
    setupDrawCanvas();

    const ta = document.getElementById('source-editor');
    ta.value = DX_SOURCE;
    syncHighlight();
    ta.addEventListener('input', syncHighlight);
    ta.addEventListener('scroll', syncScroll);
    ta.addEventListener('keydown', function(e) {
        if (e.key === 'Tab') {
            e.preventDefault();
            const start = ta.selectionStart, end = ta.selectionEnd;
            ta.value = ta.value.substring(0, start) + '    ' + ta.value.substring(end);
            ta.selectionStart = ta.selectionEnd = start + 4;
            syncHighlight();
        }
    });

    document.getElementById('btn-train').addEventListener('click', startTraining);
    document.getElementById('btn-stop').addEventListener('click', stopTraining);

    window.addEventListener('resize', function() {
        if (epochLosses.length > 0) drawLossCurve();
    });

    // Start loading WASM transpiler + Pyodide worker
    initWasm();
    initWorker();
}

document.addEventListener('DOMContentLoaded', init);
</script>
</body>
</html>
'''

if __name__ == '__main__':
    main()
