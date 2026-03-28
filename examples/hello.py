def greet(name: str) -> str:
    return f"Hello, {name}!"

x: int = 42
y = x + 1
result = greet("world")
print(result)

nums = [i * 2 for i in range(10) if i > 3]

class Point:
    x: float = 0.0
    y: float = 0.0

p = Point(1.0, 2.0)

for n in nums:
    if n > 10:
        print(n)
    elif n > 5:
        print(n)
    else:
        pass
