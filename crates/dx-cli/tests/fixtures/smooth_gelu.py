import numpy as np

@smooth_primitive
def gelu(x):
    return 0.5 * x * (1.0 + np.tanh(np.sqrt(2.0 / np.pi) * (x + 0.044715 * x ** 3)))

# Numerical gradient check
x = 1.5
h = 1e-5
numerical = (gelu(x + h) - gelu(x - h)) / (2 * h)
symbolic = d gelu(x) / d x

diff = abs(symbolic - numerical)
print(f"numerical = {numerical:.6f}")
print(f"symbolic = {symbolic:.6f}")
print(f"diff = {diff:.8f}")
if diff < 1e-4:
    print("gelu_grad_ok")
else:
    print(f"gelu_grad_FAIL: diff={diff}")
