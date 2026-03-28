class Acc:
    def __init__(self):
        self.total = 0
    def handle(self, req):
        op = req[0]
        if op == "Acc.add":
            self.total += req[1]
            return self.total
        return None

def run_acc():
    acc = Acc()
    with acc:
        a = perform Acc.add(10)
        b = perform Acc.add(20)
        c = perform Acc.add(30)
    return f"{a} {b} {c} total={acc.total}"

print(run_acc())
