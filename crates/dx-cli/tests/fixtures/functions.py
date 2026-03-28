def greet(name: str) -> str:
    return f"Hello, {name}!"

def add(a: int, b: int) -> int:
    return a + b

msg = greet("world")
print(msg)
s = add(10, 32)
print(f"sum = {s}")
