class Counter:
    def __init__(self):
        self.count = 0
    def handle(self, req):
        op = req[0]
        if op == "Counter.inc":
            self.count += 1
            return self.count
        return None

with Counter():
    a = perform Counter.inc()
    b = perform Counter.inc()
    c = perform Counter.inc()
    print(f"a={a} b={b} c={c}")
