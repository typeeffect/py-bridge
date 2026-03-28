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
        return None

class Logger:
    def __init__(self):
        self.log = []
    def handle(self, req):
        op = req[0]
        if op == "Logger.log":
            self.log.append(req[1])
            return None
        return None

# Each handler handles its own operations
logger = Logger()
state = State(0)
with state:
    perform State.put(42)
    x = perform State.get()

with logger:
    perform Logger.log(f"state is {x}")
    perform Logger.log("done")

print(f"log = {logger.log}")
print(f"state = {state.val}")
