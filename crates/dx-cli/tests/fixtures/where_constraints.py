# Type class constraints with where clause

class Show(a):
    def show(x: a) -> str: ...

instance Show(int):
    def show(x):
        return f"int:{x}"

instance Show(str):
    def show(x):
        return f"str:{x}"

class Eq(a):
    def eq(x: a, y: a) -> bool: ...

instance Eq(int):
    def eq(x, y):
        return x == y

instance Eq(str):
    def eq(x, y):
        return x == y

# Function with single constraint
def show_twice(x) where Show(a):
    return show(x) + " " + show(x)

print(show_twice(42))       # int:42 int:42
print(show_twice("hello"))  # str:hello str:hello

# Function with multiple constraints
def show_if_equal(x, y) where Eq(a), Show(a):
    if eq(x, y):
        return show(x) + " == " + show(y)
    return show(x) + " != " + show(y)

print(show_if_equal(1, 1))       # int:1 == int:1
print(show_if_equal(1, 2))       # int:1 != int:2
print(show_if_equal("a", "a"))   # str:a == str:a

# Function with return type and constraint
def describe(x) -> str where Show(a):
    return "value: " + show(x)

print(describe(99))  # value: int:99

print("WHERE_OK")
