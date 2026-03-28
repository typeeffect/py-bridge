class Amb:
    def handle(self, req, k):
        if req[0] == "Amb.choose":
            for v in req[1]:
                k(v)

def safe(queens, col):
    row = len(queens)
    for r in range(len(queens)):
        c = queens[r]
        if c == col or abs(c - col) == abs(r - row):
            return False
    return True

results = []
def solve(n):
    with multi Amb():
        q0 = perform Amb.choose(list(range(n)))
        q1 = perform Amb.choose(list(range(n)))
        q2 = perform Amb.choose(list(range(n)))
        q3 = perform Amb.choose(list(range(n)))
        queens = [q0, q1, q2, q3]
        if safe([], q0) and safe([q0], q1) and safe([q0, q1], q2) and safe([q0, q1, q2], q3):
            results.append(queens)

solve(4)
print(f"solutions = {len(results)}")
for s in results:
    print(s)
