# Test mat x mat dimension propagation
# A: [3,4] @ B: [4,5] → [3,5]
# A: [3,4] @ C: [7,5] → error (4 != 7)

def ok(A: Tensor[3, 4], B: Tensor[4, 5]) -> Tensor[3, 5]:
    return A @ B

def bad(A: Tensor[3, 4], C: Tensor[7, 5]) -> Tensor[3, 5]:
    return A @ C
