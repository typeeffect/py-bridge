# global and nonlocal statements

counter = 0

def increment():
    global counter
    counter = counter + 1

increment()
increment()
increment()
print(counter)  # 3

def outer():
    x = 10
    def inner():
        nonlocal x
        x = x + 5
    inner()
    inner()
    return x

print(outer())  # 20

# global with multiple names
a = 1
b = 2

def swap_globals():
    global a, b
    tmp = a
    a = b
    b = tmp

swap_globals()
print(a)  # 2
print(b)  # 1

print("GLOBAL_NONLOCAL_OK")
