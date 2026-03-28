import numpy as np

@smooth_primitive
def weighted(x, w):
    return x * w

# Test: d/dx(x*w) at x=3, w=5 should be w=5
x = 3.0
w = 5.0
gx = d weighted(x, w) / d x
print(f"grad_x = {gx}")

# Test: d/dw(x*w) at x=3, w=5 should be x=3
gw = d weighted(x, w) / d w
print(f"grad_w = {gw}")
