"""
Test: dx transpiler produces runnable JAX code.
This IS the raw output of: dx transpile --target jax examples/mnist.py
No manual edits. Run: python tests/test_mnist_jax.py
"""
import jax
import jax.numpy as jnp
from jax import grad, jit, vmap
from typing import NamedTuple
import numpy as np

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
        if isinstance(other, (int, float)):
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
def neg_log(probs, label):
    return -jnp.log((probs[label] + 0.000000000001))
def loss(net, x, label):
    probs = forward(net, x)
    return neg_log(probs, label)
x0 = jnp.array([1.0, 0.0, 1.0, 0.0])
x1 = jnp.array([0.0, 1.0, 0.0, 1.0])
x2 = jnp.array([1.0, 1.0, 0.0, 0.0])
x3 = jnp.array([0.0, 0.0, 1.0, 1.0])
inputs = [x0, x1, x2, x3]
labels = [0, 1, 0, 1]
np.random.seed(42)
net = Net(w1=jnp.array(np.random.randn(3, 4) * 0.5), b1=jnp.zeros(3), w2=jnp.array(np.random.randn(2, 3) * 0.5), b2=jnp.zeros(2))
lr = 0.1
print("training 4->3->2 net")
for epoch in range(100):
    for i in range(len(inputs)):
        x = inputs[i]
        label = labels[i]
        grads = jax.grad(loss)(net, x, label)
        net = (net - (lr * grads))
    if ((epoch % 20) == 0):
        total_loss = 0.0
        for i in range(len(inputs)):
            total_loss = (total_loss + loss(net, inputs[i], labels[i]))
        print(f"epoch {epoch}  loss {total_loss}")
correct = 0
for i in range(len(inputs)):
    probs = forward(net, inputs[i])
    pred = jnp.argmax(probs)
    if (pred == labels[i]):
        correct = (correct + 1)
if (correct == 4):
    print(f"converged ({correct}/4)")
else:
    print(f"not converged ({correct}/4)")

assert correct == 4, f"Expected 4/4, got {correct}/4"
