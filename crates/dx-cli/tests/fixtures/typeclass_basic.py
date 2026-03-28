class Show(a):
    def show(x: a) -> str: ...

instance Show(int):
    def show(x):
        return str(x)

instance Show(float):
    def show(x):
        return f"{x:.2f}"

instance Show(bool):
    def show(x):
        return "true" if x else "false"

print(show(42))
print(show(3.14159))
print(show(True))
print(show(False))
