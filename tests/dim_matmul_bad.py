# Test matmul dimension mismatch
# w: Tensor[10, 128] but x: Tensor[784] — inner dims 128 != 784

def broken(w: Tensor[10, 128], x: Tensor[784]) -> Tensor[10]:
    return w @ x
