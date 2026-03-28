# try/except/finally — full Python exception handling

# Basic try/except
try:
    x = 1 / 0
except ZeroDivisionError:
    x = -1
print(x)  # -1

# except with 'as'
try:
    y = int("abc")
except ValueError as e:
    y = 0
    msg = str(e)
print(y)  # 0

# Multiple except clauses
try:
    z = [1, 2, 3][10]
except IndexError:
    z = 99
except TypeError:
    z = 88
print(z)  # 99

# try/except/else/finally
result = []
try:
    v = 42
except Exception:
    result.append("except")
else:
    result.append("else")
finally:
    result.append("finally")
print(result)  # ['else', 'finally']

# Bare except
try:
    w = 1 / 0
except:
    w = 0
print(w)  # 0

# raise
try:
    raise ValueError("test error")
except ValueError as e:
    caught = str(e)
print(caught)  # test error

# raise from
try:
    try:
        raise KeyError("original")
    except KeyError as orig:
        raise RuntimeError("wrapped") from orig
except RuntimeError as e:
    final = str(e)
print(final)  # wrapped

# Bare raise (re-raise)
try:
    try:
        raise TypeError("inner")
    except TypeError:
        raise
except TypeError as e:
    reraised = str(e)
print(reraised)  # inner

# try/finally without except
cleanup = False
try:
    a = 10
finally:
    cleanup = True
print(cleanup)  # True

print("TRY_EXCEPT_OK")
