state = [0]

def inc():
    state[0] = state[0] + 1
    return state[0]

a = inc()
b = inc()
c = inc()
print(f"a={a} b={b} c={c}")
