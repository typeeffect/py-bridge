# *args and **kwargs — variadic function parameters

# Basic *args
def sum_all(*args):
    total = 0
    for x in args:
        total = total + x
    return total

print(sum_all(1, 2, 3))  # 6
print(sum_all(10, 20))  # 30

# Basic **kwargs
def greet(**kwargs):
    if "name" in kwargs:
        return "hello " + kwargs["name"]
    return "hello stranger"

print(greet(name="world"))  # hello world
print(greet())  # hello stranger

# Mixed positional + *args
def first_and_rest(first, *rest):
    return first + sum_all(*rest)

print(first_and_rest(100, 1, 2, 3))  # 106

# Mixed positional + **kwargs
def make_point(x, y, **extra):
    result = {"x": x, "y": y}
    for k in extra:
        result[k] = extra[k]
    return result

p = make_point(1, 2, z=3)
print(p["x"])  # 1
print(p["z"])  # 3

# *args unpacking at call site
def add3(a, b, c):
    return a + b + c

nums = [10, 20, 30]
print(add3(*nums))  # 60

# **kwargs unpacking at call site
def info(name, age):
    return name + " " + str(age)

d = {"name": "alice", "age": 30}
print(info(**d))  # alice 30

# All together: positional + *args + **kwargs
def flexible(a, b, *args, **kwargs):
    total = a + b
    for x in args:
        total = total + x
    if "bonus" in kwargs:
        total = total + kwargs["bonus"]
    return total

print(flexible(1, 2, 3, 4, bonus=10))  # 20

print("ARGS_KWARGS_OK")
