import numpy as np

def f(x):
    return x * x + 3.0 * x + 1.0

x = 2.0
g = d f(x) / d x
print(f"grad = {g}")
