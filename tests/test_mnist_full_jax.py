"""
Full MNIST training — JAX.
Model transpiled from: dx transpile --target jax examples/mnist_full.py
Data loading: torchvision (for dataset download, converted to jax arrays).

Run:  python tests/test_mnist_full_jax.py
Requires: pip install jax jaxlib torchvision
"""
import time
import jax
import jax.numpy as jnp
from jax import grad, jit
from typing import NamedTuple
import numpy as np
from torchvision import datasets

# ══════════════════════════════════════════════════════
# Model (transpiled from dx — zero manual edits)
# ══════════════════════════════════════════════════════

class Net(NamedTuple):
    w1: jnp.ndarray = None
    b1: jnp.ndarray = None
    w2: jnp.ndarray = None
    b2: jnp.ndarray = None

    def __sub__(self, other):
        return Net(*(a - b for a, b in zip(self, other)))
    def __add__(self, other):
        return Net(*(a + b for a, b in zip(self, other)))
    def __mul__(self, other):
        if not isinstance(other, tuple):
            return Net(*(a * other for a in self))
        return Net(*(a * b for a, b in zip(self, other)))
    def __rmul__(self, other):
        return self.__mul__(other)
    def __neg__(self):
        return Net(*(-a for a in self))

def relu(x):
    return (x * (x > 0))

def softmax(x):
    e = jnp.exp((x - jnp.max(x)))
    return (e / jnp.sum(e))

def forward(net, x):
    h = relu(((net.w1 @ x) + net.b1))
    return softmax(((net.w2 @ h) + net.b2))

def cross_entropy(probs, label):
    return -jnp.log((probs[label] + 0.000000000001))

def loss_fn(net, x, label):
    probs = forward(net, x)
    return cross_entropy(probs, label)

def train_step(net, x, label, lr):
    grads = jax.grad(loss_fn)(net, x, label)
    return (net - (lr * grads))

def accuracy(net, images, labels, n):
    correct = 0
    for i in range(n):
        probs = forward(net, images[i])
        if (jnp.argmax(probs) == labels[i]):
            correct = (correct + 1)
    return (correct / n)

# ══════════════════════════════════════════════════════
# Data loading + training loop
# ══════════════════════════════════════════════════════

# JIT-compile the hot path (label and lr are static for tracing)
@jit
def train_step_jit(net, x, label, lr):
    grads = jax.grad(loss_fn)(net, x, label)
    return (net - (lr * grads))

print("Loading MNIST...")
train_ds = datasets.MNIST("./data", train=True, download=True)
test_ds = datasets.MNIST("./data", train=False, download=True)

# Flatten to vectors, normalize to [0,1]
train_images = jnp.array(train_ds.data.numpy().reshape(-1, 784).astype(np.float32) / 255.0)
train_labels = jnp.array(train_ds.targets.numpy())
test_images = jnp.array(test_ds.data.numpy().reshape(-1, 784).astype(np.float32) / 255.0)
test_labels = jnp.array(test_ds.targets.numpy())

n_train = len(train_images)
n_test = len(test_images)

# Init
np.random.seed(42)
net = Net(
    w1=jnp.array(np.random.randn(128, 784).astype(np.float32) * 0.05),
    b1=jnp.zeros(128),
    w2=jnp.array(np.random.randn(10, 128).astype(np.float32) * 0.05),
    b2=jnp.zeros(10),
)
lr = 0.01

print(f"Training: {n_train} samples, Testing: {n_test} samples")
print(f"Architecture: 784 → 128 → 10, lr={lr}")
print()

key = jax.random.PRNGKey(0)

for epoch in range(20):
    t0 = time.time()

    # SGD: one gradient step per sample (full pass)
    key, subkey = jax.random.split(key)
    indices = jax.random.permutation(subkey, n_train)
    for i in range(min(n_train, 10000)):  # 10k samples per epoch for speed
        idx = int(indices[i])
        net = train_step_jit(net, train_images[idx], train_labels[idx].item(), lr)

    dt = time.time() - t0

    # Evaluate on first 1000 test samples
    acc = accuracy(net, test_images, test_labels, min(1000, n_test))
    # Sample loss
    l = float(loss_fn(net, test_images[0], test_labels[0].item()))
    print(f"epoch {epoch:2d}  acc={acc:.3f}  loss={l:.4f}  ({dt:.1f}s)")

# Final accuracy on full test set
final_acc = accuracy(net, test_images, test_labels, n_test)
print(f"\nFinal test accuracy: {final_acc:.3f} ({int(final_acc * n_test)}/{n_test})")
