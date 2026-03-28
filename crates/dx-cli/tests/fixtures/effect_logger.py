class Logger:
    def __init__(self):
        self.messages = []
    def handle(self, req):
        op = req[0]
        if op == "Logger.log":
            msg = req[1]
            self.messages.append(msg)
            return len(self.messages)
        return None

logger = Logger()
with logger:
    n1 = perform Logger.log("hello")
    n2 = perform Logger.log("world")
    n3 = perform Logger.log("done")
    print(f"logged {n1} {n2} {n3}")

print(f"messages = {logger.messages}")
