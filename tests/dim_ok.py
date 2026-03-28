# Test dimension checking — correct dimensions

class Net:
    w1: Tensor[128, 784] = None
    b1: Tensor[128] = None
    w2: Tensor[10, 128] = None
    b2: Tensor[10] = None

def forward(net: Net, x: Tensor[784]) -> Tensor[10]:
    h = net.w1 @ x + net.b1
    return net.w2 @ h + net.b2
