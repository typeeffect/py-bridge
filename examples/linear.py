import numpy as np

def relu(x: Tensor[128]) -> Tensor[128]:
    return x * (x > 0)

def linear(w: Tensor[784, 128], b: Tensor[128], x: Tensor[784]) -> Tensor[128]:
    return x @ w + b

def cross_entropy(logits: Tensor[10], target: int) -> float:
    probs = softmax(logits)
    return -log(probs[target])

def train_step(model, x, y, lr: float = 0.01):
    logits = model(x)
    loss = cross_entropy(logits, y)
    grads = d loss / d model
    return model - lr * grads

class MLP:
    w1: Tensor[784, 128] = None
    b1: Tensor[128] = None
    w2: Tensor[128, 10] = None
    b2: Tensor[10] = None

for epoch in range(10):
    for x, y in train_data:
        model = train_step(model, x, y)
    print(f"epoch {epoch}")
