# Effect forwarding — inner handler forwards unhandled ops to outer handler

class Logger:
    def __init__(self):
        self.log = []
    def handle(self, req):
        op = req[0]
        if op == "Logger.log":
            self.log.append(req[1])
            return None
        return _UNHANDLED  # forward unknown ops

class State:
    def __init__(self, init):
        self.val = init
    def handle(self, req):
        op = req[0]
        if op == "State.get":
            return self.val
        if op == "State.put":
            self.val = req[1]
            return None
        return _UNHANDLED

# Test 1: nested with forwarding — Logger inside State
logger1 = Logger()
state1 = State(0)
with state1:
    with logger1:
        perform State.put(42)
        x = perform State.get()
        perform Logger.log("got " + str(x))

print(logger1.log)   # ['got 42']
print(state1.val)    # 42

# Test 2: reverse nesting — State inside Logger
logger2 = Logger()
state2 = State(10)
with logger2:
    with state2:
        perform Logger.log("before")
        perform State.put(99)
        y = perform State.get()
        perform Logger.log("after " + str(y))

print(logger2.log)   # ['before', 'after 99']
print(state2.val)    # 99

# Test 3: three levels deep
class Counter:
    def __init__(self):
        self.n = 0
    def handle(self, req):
        op = req[0]
        if op == "Counter.inc":
            self.n = self.n + 1
            return self.n
        return _UNHANDLED

logger3 = Logger()
state3 = State(0)
counter3 = Counter()
with logger3:
    with state3:
        with counter3:
            c1 = perform Counter.inc()
            perform State.put(c1 * 10)
            v = perform State.get()
            perform Logger.log("count=" + str(c1) + " state=" + str(v))
            c2 = perform Counter.inc()
            perform Logger.log("count=" + str(c2))

print(logger3.log)   # ['count=1 state=10', 'count=2']
print(state3.val)    # 10
print(counter3.n)    # 2

print("EFFECT_FORWARD_OK")
