class Show(a):
    def show(x: a) -> str: ...

instance Show(int):
    def show(x):
        return f"int:{x}"

instance Show(str):
    def show(x):
        return f"str:{x}"

instance Show(bool):
    def show(x):
        return "bool:true" if x else "bool:false"

class Eq(a):
    def eq(x: a, y: a) -> bool: ...

instance Eq(int):
    def eq(x, y):
        return x == y

instance Eq(str):
    def eq(x, y):
        return x == y

# Direct literal dispatch
print(show(42))
print(show("hello"))
print(show(True))

# Eq dispatch
print(eq(1, 1))
print(eq(1, 2))
print(eq("a", "a"))
print(eq("a", "b"))

# Variable dispatch
n = 99
print(show(n))

msg = "world"
print(show(msg))

print("done")
