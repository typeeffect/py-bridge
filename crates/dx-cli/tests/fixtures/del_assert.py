# del and assert statements

# del single variable
x = 42
del x

# del from dict
d = {"a": 1, "b": 2, "c": 3}
del d["b"]
print(len(d))  # 2

# del from list
lst = [1, 2, 3, 4, 5]
del lst[2]
print(lst)  # [1, 2, 4, 5]

# assert without message
assert True
assert 1 + 1 == 2

# assert with message
assert len(lst) == 4, "list should have 4 elements"

# del multiple
a = 1
b = 2
del a, b

print("DEL_ASSERT_OK")
