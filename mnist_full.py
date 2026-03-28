import numpy as np

class Net:
    w1: Tensor[128, 784] = None
    b1: Tensor[128] = None
    w2: Tensor[10, 128] = None
    b2: Tensor[10] = None

def relu(x):
    return x * (x > 0)

def softmax(x):
    e = np.exp(x - np.max(x))
    return e / np.sum(e)

def forward(net, x):
    h = relu(net.w1 @ x + net.b1)
    return softmax(net.w2 @ h + net.b2)

def cross_entropy(probs, label):
    return -np.log(probs[label] + 1e-12)

def loss_fn(net, x, label):
    probs = forward(net, x)
    return cross_entropy(probs, label)

np.random.seed(42)
net = Net(
    w1=np.random.randn(128, 784) * 0.05,
    b1=np.zeros(128),
    w2=np.random.randn(10, 128) * 0.05,
    b2=np.zeros(10)
)
lr = 0.01

def train_step(net, x, label, lr):
    grads = d loss_fn(net, x, label) / d net
    return net - lr * grads

def accuracy(net, images, labels, n):
    correct = 0
    for i in range(n):
        probs = forward(net, images[i])
        if np.argmax(probs) == labels[i]:
            correct = correct + 1
    return correct / n

(train_images, train_labels, test_images, test_labels) = load_mnist()
n_train = len(train_images)
n_test = len(test_images)

print(f"Training on {n_train} samples")

for epoch in range(20):
    indices = np.random.permutation(n_train)
    for i in range(min(n_train, 10000)):
        idx = indices[i]
        net = train_step(net, train_images[idx], train_labels[idx], lr)

    acc = accuracy(net, test_images, test_labels, min(1000, n_test))
    l = loss_fn(net, test_images[0], test_labels[0])
    print(f"epoch {epoch}  acc={round(float(acc), 3)}  loss={round(float(l), 4)}")

final_acc = accuracy(net, test_images, test_labels, n_test)
print(f"Final accuracy: {round(float(final_acc), 3)} ({int(float(final_acc) * n_test)}/{n_test})")
