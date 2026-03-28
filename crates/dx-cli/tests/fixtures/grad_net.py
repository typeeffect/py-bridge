import numpy as np

class Net:
    w: Tensor[3, 4] = None
    b: Tensor[3] = None

def relu(x):
    return x * (x > 0)

def forward(net, x):
    return relu(net.w @ x + net.b)

def loss(net, x, label):
    logits = forward(net, x)
    probs = np.exp(logits - np.max(logits))
    probs = probs / np.sum(probs)
    return -np.log(probs[label] + 1e-12)

np.random.seed(42)
net = Net(
    w=np.random.randn(3, 4) * 0.5,
    b=np.zeros(3)
)
x = np.array([1.0, 0.0, 1.0, 0.0])
label = 0

loss0 = loss(net, x, label)
grads = d loss(net, x, label) / d net
net2 = net - 0.1 * grads
loss1 = loss(net2, x, label)

print("loss0 =", round(loss0, 4))
print("loss1 =", round(loss1, 4))
if loss1 < loss0:
    print("loss decreased")
else:
    print("loss did NOT decrease")
