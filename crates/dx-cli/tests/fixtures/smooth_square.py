import numpy as np

@smooth_primitive
def square(x):
    return x * x

# Test 1: plain call (no AD) — should just work
y = square(3.0)
print(f"square(3) = {y}")

# Test 2: AD — d/dx(x^2) at x=3.0 should be 6.0
x = 3.0
g = d square(x) / d x
print(f"grad = {g}")
