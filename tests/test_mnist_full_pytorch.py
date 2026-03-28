"""
Full MNIST training — PyTorch.
Model transpiled from: dx transpile --target pytorch examples/mnist_full.py
Data loading: torchvision.

Run:  python tests/test_mnist_full_pytorch.py
Requires: pip install torch torchvision
"""
import time
import torch
import torch.nn.functional as F
from typing import NamedTuple
from torchvision import datasets, transforms

# ══════════════════════════════════════════════════════
# Model (transpiled from dx — zero manual edits)
# ══════════════════════════════════════════════════════

class Net(NamedTuple):
    w1: torch.Tensor = None
    b1: torch.Tensor = None
    w2: torch.Tensor = None
    b2: torch.Tensor = None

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
    e = torch.exp((x - torch.max(x)))
    return (e / torch.sum(e))

def forward(net, x):
    h = relu(((net.w1 @ x) + net.b1))
    return softmax(((net.w2 @ h) + net.b2))

def cross_entropy(probs, label):
    return -torch.log((probs[label] + 0.000000000001))

def loss_fn(net, x, label):
    probs = forward(net, x)
    return cross_entropy(probs, label)

def train_step(net, x, label, lr):
    grads = torch.func.grad(loss_fn)(net, x, label)
    return (net - (lr * grads))

def accuracy(net, images, labels, n):
    correct = 0
    for i in range(n):
        probs = forward(net, images[i])
        if (torch.argmax(probs) == labels[i]):
            correct = (correct + 1)
    return (correct / n)

# ══════════════════════════════════════════════════════
# Data loading + training loop
# ══════════════════════════════════════════════════════

print("Loading MNIST...")
train_ds = datasets.MNIST("./data", train=True, download=True, transform=transforms.ToTensor())
test_ds = datasets.MNIST("./data", train=False, download=True, transform=transforms.ToTensor())

# Flatten to vectors, normalize to [0,1]
train_images = train_ds.data.float().reshape(-1, 784) / 255.0
train_labels = train_ds.targets
test_images = test_ds.data.float().reshape(-1, 784) / 255.0
test_labels = test_ds.targets

n_train = len(train_images)
n_test = len(test_images)

# Init
torch.manual_seed(42)
net = Net(
    w1=torch.randn(128, 784) * 0.05,
    b1=torch.zeros(128),
    w2=torch.randn(10, 128) * 0.05,
    b2=torch.zeros(10),
)
lr = 0.01

print(f"Training: {n_train} samples, Testing: {n_test} samples")
print(f"Architecture: 784 → 128 → 10, lr={lr}")
print()

for epoch in range(20):
    t0 = time.time()

    # SGD: one gradient step per sample (full pass)
    indices = torch.randperm(n_train)
    for i in range(min(n_train, 10000)):  # 10k samples per epoch for speed
        idx = indices[i].item()
        net = train_step(net, train_images[idx], train_labels[idx].item(), lr)

    dt = time.time() - t0

    # Evaluate on first 1000 test samples
    acc = accuracy(net, test_images, test_labels, min(1000, n_test))
    # Sample loss
    l = loss_fn(net, test_images[0], test_labels[0].item())
    print(f"epoch {epoch:2d}  acc={acc:.3f}  loss={l:.4f}  ({dt:.1f}s)")

# Final accuracy on full test set
final_acc = accuracy(net, test_images, test_labels, n_test)
print(f"\nFinal test accuracy: {final_acc:.3f} ({int(final_acc * n_test)}/{n_test})")
