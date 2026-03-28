# Test comptime if — compile-time target selection

def greet():
    comptime if TARGET == "pytorch":
        print("Hello from PyTorch!")
    elif TARGET == "jax":
        print("Hello from JAX!")
    else:
        print("Hello from Python!")

greet()
