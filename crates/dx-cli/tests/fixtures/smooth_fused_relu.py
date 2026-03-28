import numpy as np

@smooth_primitive
def my_relu(x):
    return x if x > 0 else 0.0

@backward(my_relu)
def my_relu_bwd(x, dout):
    return dout if x > 0 else 0.0

# Test: d/dx(relu(x)) at x=3.0 should be 1.0
x = 3.0
g1 = d my_relu(x) / d x
print(f"grad_pos = {g1}")

# Test: d/dx(relu(x)) at x=-2.0 should be 0.0
x = -2.0
g2 = d my_relu(x) / d x
print(f"grad_neg = {g2}")
