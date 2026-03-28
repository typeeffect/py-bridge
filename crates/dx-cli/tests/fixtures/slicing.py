import numpy as np

# Basic list slicing
xs = [10, 20, 30, 40, 50]
a = xs[1:3]
print(a)  # [20, 30]

b = xs[:2]
print(b)  # [10, 20]

c = xs[3:]
print(c)  # [40, 50]

d = xs[::2]
print(d)  # [10, 30, 50]

e = xs[1::2]
print(e)  # [20, 40]

f = xs[::-1]
print(f)  # [50, 40, 30, 20, 10]

# String slicing
s = "hello world"
g = s[0:5]
print(g)  # hello

h = s[::-1]
print(h)  # dlrow olleh

# Slice with negative indices
i = xs[-2:]
print(i)  # [40, 50]

# Full slice (copy)
j = xs[:]
print(j)  # [10, 20, 30, 40, 50]

print("SLICING_OK")
