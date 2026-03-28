# Generators and yield

# Basic generator
def count_up(n):
    i = 0
    while i < n:
        yield i
        i = i + 1

result = list(count_up(5))
print(result)  # [0, 1, 2, 3, 4]

# Generator with return value consumed by for loop
def squares(n):
    for i in range(n):
        yield i * i

sq = []
for x in squares(4):
    sq.append(x)
print(sq)  # [0, 1, 4, 9]

# yield from
def inner():
    yield 1
    yield 2

def outer():
    yield 0
    yield from inner()
    yield 3

print(list(outer()))  # [0, 1, 2, 3]

# Generator as iterator protocol
def fibonacci():
    a = 0
    b = 1
    while True:
        yield a
        tmp = a
        a = b
        b = tmp + b

fib = fibonacci()
first_8 = []
for _ in range(8):
    first_8.append(next(fib))
print(first_8)  # [0, 1, 1, 2, 3, 5, 8, 13]

# Bare yield
def toggle():
    while True:
        yield

t = toggle()
next(t)

# send() to generator
def accumulator():
    total = 0
    while True:
        x = yield total
        if x is None:
            break
        total = total + x

acc = accumulator()
next(acc)
print(acc.send(10))  # 10
print(acc.send(20))  # 30
print(acc.send(5))   # 35

print("GENERATORS_OK")
