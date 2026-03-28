"""
Test: dx transpiler produces runnable PyTorch code.
This IS the raw output of: dx transpile --target pytorch examples/mnist.py
No manual edits. Run: python tests/test_mnist_pytorch.py
"""
import torch
import torch.nn.functional as F
from typing import NamedTuple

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
    e = torch.exp((x - torch.max(x)))
    return (e / torch.sum(e))
def forward(net, x):
    h = relu(((net.w1 @ x) + net.b1))
    return softmax(((net.w2 @ h) + net.b2))
def neg_log(probs, label):
    return -torch.log((probs[label] + 0.000000000001))
def loss(net, x, label):
    probs = forward(net, x)
    return neg_log(probs, label)
x0 = torch.tensor([1.0, 0.0, 1.0, 0.0])
x1 = torch.tensor([0.0, 1.0, 0.0, 1.0])
x2 = torch.tensor([1.0, 1.0, 0.0, 0.0])
x3 = torch.tensor([0.0, 0.0, 1.0, 1.0])
inputs = [x0, x1, x2, x3]
labels = [0, 1, 0, 1]
torch.manual_seed(42)
net = Net(w1=(torch.randn(3, 4) * 0.5), b1=torch.zeros(3), w2=(torch.randn(2, 3) * 0.5), b2=torch.zeros(2))
lr = 0.1
print("training 4->3->2 net")
for epoch in range(100):
    for i in range(len(inputs)):
        x = inputs[i]
        label = labels[i]
        grads = torch.func.grad(loss)(net, x, label)
        net = (net - (lr * grads))
    if ((epoch % 20) == 0):
        total_loss = 0.0
        for i in range(len(inputs)):
            total_loss = (total_loss + loss(net, inputs[i], labels[i]))
        print(f"epoch {epoch}  loss {total_loss}")
correct = 0
for i in range(len(inputs)):
    probs = forward(net, inputs[i])
    pred = torch.argmax(probs)
    if (pred == labels[i]):
        correct = (correct + 1)
if (correct == 4):
    print(f"converged ({correct}/4)")
else:
    print(f"not converged ({correct}/4)")

assert correct == 4, f"Expected 4/4, got {correct}/4"
