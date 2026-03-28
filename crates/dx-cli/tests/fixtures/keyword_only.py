# Keyword-only parameters

def greet(name, *, greeting="Hello"):
    return f"{greeting}, {name}!"

print(greet("Alice"))                    # Hello, Alice!
print(greet("Bob", greeting="Hi"))       # Hi, Bob!

def configure(host, port, *, timeout=30, retries=3):
    return f"{host}:{port} t={timeout} r={retries}"

print(configure("localhost", 8080))                      # localhost:8080 t=30 r=3
print(configure("localhost", 8080, timeout=60))           # localhost:8080 t=60 r=3
print(configure("localhost", 8080, retries=5, timeout=10)) # localhost:8080 t=10 r=5

# Keyword-only without defaults
def divide(a, b, *, precise):
    if precise:
        return a / b
    return a // b

print(divide(7, 2, precise=True))   # 3.5
print(divide(7, 2, precise=False))  # 3

print("KEYWORD_ONLY_OK")
