# char_gpt.py — Character-level GPT trained on Shakespeare
#
# 4-block transformer: causal attention, layer norm, GELU, FFN.
# 5 nested value classes: LN, Attn, FFN, Block, GPT
#
# Transpile & run:
#   dx run --target pytorch examples/char_gpt.py
#   dx run --target jax     examples/char_gpt.py
#
# dx extensions:
#   - Tensor[m, n]  dimension types
#   - d gpt_loss(...) / d model   Leibniz derivative
#   - model - lr * grads   recursive arithmetic on nested value classes

import numpy as np
import random

# ── Network types ──

class LN:
    gamma: Tensor[128] = None
    beta: Tensor[128] = None

class Attn:
    wq: Tensor[128, 128] = None
    wk: Tensor[128, 128] = None
    wv: Tensor[128, 128] = None
    wo: Tensor[128, 128] = None

class FFN:
    w1: Tensor[512, 128] = None
    b1: Tensor[512] = None
    w2: Tensor[128, 512] = None
    b2: Tensor[128] = None

class Block:
    ln1: LN = None
    attn: Attn = None
    ln2: LN = None
    ffn: FFN = None

class GPT:
    tok_emb: Tensor[65, 128] = None
    pos_emb: Tensor[128, 128] = None
    b0: Block = None
    b1: Block = None
    b2: Block = None
    b3: Block = None
    ln_f: LN = None

# ── Helpers ──

def gelu(x):
    return 0.5 * x * (1.0 + np.tanh(np.sqrt(2.0 / 3.14159265) * (x + 0.044715 * x ** 3.0)))

def layer_norm(x, gamma, beta):
    mu = np.mean(x, axis=-1, keepdims=True)
    var = np.mean((x - mu) ** 2, axis=-1, keepdims=True)
    return gamma * (x - mu) / np.sqrt(var + 1e-5) + beta

def softmax_rows(x):
    e = np.exp(x - np.max(x, axis=-1, keepdims=True))
    return e / np.sum(e, axis=-1, keepdims=True)

def causal_mask(seq_len):
    return np.triu(np.ones((seq_len, seq_len)), k=1) * -1e9

def cross_entropy_seq(logits, targets):
    probs = softmax_rows(logits)
    n = len(targets)
    loss = 0.0
    for i in range(n):
        loss = loss - np.log(probs[i][targets[i]] + 1e-12)
    return loss / n

# ── Attention ──

def causal_attention(Q, K, V):
    d_k = Q.shape[1]
    scale = 1.0 / float(d_k) ** 0.5
    scores = scale * (Q @ K.T)
    scores = scores + causal_mask(Q.shape[0])
    attn = softmax_rows(scores)
    return attn @ V

# ── Forward ──

def ln_apply(ln, x):
    return layer_norm(x, ln.gamma, ln.beta)

def attn_apply(a, x):
    Q = x @ a.wq.T
    K = x @ a.wk.T
    V = x @ a.wv.T
    return causal_attention(Q, K, V) @ a.wo.T

def ffn_apply(f, x):
    h = gelu(x @ f.w1.T + f.b1)
    return h @ f.w2.T + f.b2

def block_apply(b, x):
    h = x + attn_apply(b.attn, ln_apply(b.ln1, x))
    return h + ffn_apply(b.ffn, ln_apply(b.ln2, h))

def gpt_forward(model, tokens):
    n = len(tokens)
    x = model.tok_emb[np.array(tokens)] + model.pos_emb[np.array(range(n))]
    x = block_apply(model.b0, x)
    x = block_apply(model.b1, x)
    x = block_apply(model.b2, x)
    x = block_apply(model.b3, x)
    x = ln_apply(model.ln_f, x)
    return x @ model.tok_emb.T

# ── Loss & Training ──

def gpt_loss(model, tokens_in, tokens_out):
    logits = gpt_forward(model, tokens_in)
    return cross_entropy_seq(logits, tokens_out)

def train_step(model, tokens_in, tokens_out, lr):
    grads = d gpt_loss(model, tokens_in, tokens_out) / d model
    return model - lr * grads

# ── Init ──

np.random.seed(42)
d_model = 128
vocab_size = 65
ff_dim = 512
seq_len = 128

def make_block():
    return Block(
        ln1=LN(gamma=np.ones(d_model), beta=np.zeros(d_model)),
        attn=Attn(
            wq=np.random.randn(d_model, d_model) * 0.02,
            wk=np.random.randn(d_model, d_model) * 0.02,
            wv=np.random.randn(d_model, d_model) * 0.02,
            wo=np.random.randn(d_model, d_model) * 0.02
        ),
        ln2=LN(gamma=np.ones(d_model), beta=np.zeros(d_model)),
        ffn=FFN(
            w1=np.random.randn(ff_dim, d_model) * 0.02,
            b1=np.zeros(ff_dim),
            w2=np.random.randn(d_model, ff_dim) * 0.02,
            b2=np.zeros(d_model)
        )
    )

model = GPT(
    tok_emb=np.random.randn(vocab_size, d_model) * 0.02,
    pos_emb=np.random.randn(seq_len, d_model) * 0.02,
    b0=make_block(),
    b1=make_block(),
    b2=make_block(),
    b3=make_block(),
    ln_f=LN(gamma=np.ones(d_model), beta=np.zeros(d_model))
)

# ── Data ──

text = open("data/shakespeare.txt").read()
chars = sorted(set(text))
vocab = len(chars)
print(f"Shakespeare: {len(text)} chars, {vocab} unique")

def char_to_idx(c, chars):
    for i in range(len(chars)):
        if chars[i] == c:
            return i
    return 0

# Encode first 100K chars
max_chars = 100000
encoded = []
for ci in range(min(len(text), max_chars)):
    encoded.append(char_to_idx(text[ci], chars))
n_data = len(encoded)

# ── Generate function ──

def sample_token(logits, temperature):
    scaled = logits * (1.0 / temperature)
    mx = np.max(scaled)
    e = np.exp(scaled - mx)
    probs = e / np.sum(e)
    r = random.random()
    cumsum = 0.0
    for i in range(len(probs)):
        cumsum = cumsum + probs[i]
        if cumsum > r:
            return i
    return len(probs) - 1

def generate(model, start_tokens, n_gen, seq_len, temperature):
    tokens = list(start_tokens)
    for g in range(n_gen):
        ctx = []
        start_idx = max(0, len(tokens) - seq_len)
        for j in range(start_idx, len(tokens)):
            ctx.append(tokens[j])
        n_ctx = len(ctx)
        logits = gpt_forward(model, ctx)
        last_logits = logits[n_ctx - 1]
        next_token = sample_token(last_logits, temperature)
        tokens.append(next_token)
    return tokens

def tokens_to_str(tokens, chars):
    result = ""
    for t in tokens:
        result = result + chars[t]
    return result

# ── Training loop ──

lr = 0.003
steps_per_epoch = 500
n_epochs = 120

print(f"Training: {n_epochs} epochs x {steps_per_epoch} steps, seq_len={seq_len}, d_model={d_model}")
n_params = 4*(4*d_model*d_model + 2*d_model + 2*ff_dim*d_model + ff_dim + d_model) + vocab_size*d_model + seq_len*d_model + 2*d_model
print(f"Model: 4 blocks, ff_dim={ff_dim}, params ~{n_params}")

for epoch in range(n_epochs):
    epoch_loss = 0.0
    for step in range(steps_per_epoch):
        pos = ((epoch * steps_per_epoch + step) * 7) % (n_data - seq_len - 1)
        x_tokens = []
        y_tokens = []
        for i in range(seq_len):
            x_tokens.append(encoded[pos + i])
            y_tokens.append(encoded[pos + i + 1])
        model = train_step(model, x_tokens, y_tokens, lr)
        if step == 0:
            epoch_loss = gpt_loss(model, x_tokens, y_tokens)

    print(f"epoch {epoch}  loss={round(float(epoch_loss), 4)}")

    if epoch % 10 == 0:
        seed = [encoded[0], encoded[1], encoded[2], encoded[3]]
        gen = generate(model, seed, 200, seq_len, 0.8)
        sample = tokens_to_str(gen, chars)
        print(f"  >>> {sample}")

# ── Final generation ──

print("")
print("=== Final generation (500 chars, temperature=0.8) ===")
seed = [encoded[100], encoded[101], encoded[102], encoded[103]]
gen = generate(model, seed, 500, seq_len, 0.8)
print(tokens_to_str(gen, chars))
