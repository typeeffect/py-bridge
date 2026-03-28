# Type class instances for user-defined classes

class Show(a):
    def show(x: a) -> str: ...

instance Show(int):
    def show(x):
        return f"int:{x}"

instance Show(str):
    def show(x):
        return f"str:{x}"

class Point:
    def __init__(self, x, y):
        self.x = x
        self.y = y

instance Show(Point):
    def show(x):
        return f"Point({x.x}, {x.y})"

class Color:
    def __init__(self, r, g, b):
        self.r = r
        self.g = g
        self.b = b

instance Show(Color):
    def show(x):
        return f"rgb({x.r},{x.g},{x.b})"

# Test dispatch
print(show(42))
print(show("hello"))
p = Point(3, 4)
print(show(p))
c = Color(255, 128, 0)
print(show(c))

print("TYPECLASS_USER_OK")
