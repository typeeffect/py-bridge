# Matmul dimension mismatch: inner dims 128 != 784
def broken(w: Tensor[10, 128], x: Tensor[784]) -> Tensor[10]:
    return w @ x
