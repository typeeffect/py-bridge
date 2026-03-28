# Walrus operator :=

# Basic walrus in if
data = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10]
if (n := len(data)) > 5:
    print(f"long list: {n}")  # long list: 10

# Walrus in while
import io
lines = ["hello", "world", ""]
idx = 0
collected = []
while (line := lines[idx]) != "":
    collected.append(line)
    idx = idx + 1
print(collected)  # ['hello', 'world']

# Walrus in list comprehension filter
numbers = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10]
evens_doubled = [y for x in numbers if (y := x * 2) > 6]
print(evens_doubled)  # [8, 10, 12, 14, 16, 18, 20]

print("WALRUS_OK")
