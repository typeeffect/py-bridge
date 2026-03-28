class Amb:
    def handle(self, req, k):
        if req[0] == "Amb.flip":
            k(True)
            k(False)

with multi Amb():
    x = perform Amb.flip()
    y = perform Amb.flip()
    print(f"{x} {y}")
