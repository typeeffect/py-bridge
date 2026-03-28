//! Builtin stubs for external libraries (numpy, torch, jax).
//!
//! Instead of parsing `.pyi` files, we hardcode the top ~30 numpy functions
//! with their dimension-aware signatures. This ships with dx and gives the
//! type checker awareness of library shapes.

use dx_ir::types::*;

use crate::infer::Checker;

/// A stub entry: qualified name (e.g. "np.zeros") → function type.
struct Stub {
    name: &'static str,
    builder: fn(&mut Checker) -> Type,
}

/// Register all numpy stubs into the checker's environment.
///
/// Called from `Checker::register_builtins()`.
pub fn register_numpy_stubs(checker: &mut Checker) {
    for stub in NUMPY_STUBS {
        let ty = (stub.builder)(checker);
        checker.env.bind(stub.name.to_string(), ty, false);
    }
}

// ── Helpers ──

fn tensor(dims: Vec<NatType>) -> Type {
    Type::Tensor(dims)
}

fn fresh_nat(checker: &mut Checker) -> NatType {
    NatType::Var(checker.fresh.fresh_nat_var())
}

fn fresh_type(checker: &mut Checker) -> Type {
    Type::Var(checker.fresh.fresh_type_var())
}

fn pure_fun(params: Vec<Type>, ret: Type) -> Type {
    Type::Fun {
        params,
        effect: EffectRow::Empty,
        ret: Box::new(ret),
    }
}

// ── Stub table ──

const NUMPY_STUBS: &[Stub] = &[
    // --- Creation functions ---
    // np.zeros(m, n) → Tensor[m, n]
    Stub { name: "np.zeros", builder: np_zeros },
    // np.ones(m, n) → Tensor[m, n]
    Stub { name: "np.ones", builder: np_ones },
    // np.full(shape, fill_value) → Tensor[m, n]
    Stub { name: "np.full", builder: np_full },
    // np.eye(n) → Tensor[n, n]
    Stub { name: "np.eye", builder: np_eye },
    // np.arange(n) → Tensor[n]
    Stub { name: "np.arange", builder: np_arange },
    // np.linspace(start, stop, num) → Tensor[num]
    Stub { name: "np.linspace", builder: np_linspace },
    // np.empty(m, n) → Tensor[m, n]
    Stub { name: "np.empty", builder: np_empty },

    // --- Random ---
    // np.random.randn(m, n) → Tensor[m, n]
    Stub { name: "np.random.randn", builder: np_random_randn },
    // np.random.rand(m, n) → Tensor[m, n]
    Stub { name: "np.random.rand", builder: np_random_rand },
    // np.random.uniform(low, high, size) → Tensor[d...]
    Stub { name: "np.random.uniform", builder: np_random_uniform },
    // np.random.normal(loc, scale, size) → Tensor[d...]
    Stub { name: "np.random.normal", builder: np_random_normal },
    // np.random.seed(int) → None
    Stub { name: "np.random.seed", builder: np_random_seed },
    // np.random.permutation(n) → Tensor[n]
    Stub { name: "np.random.permutation", builder: np_random_permutation },

    // --- Element-wise math ---
    // np.exp(Tensor[d...]) → Tensor[d...]
    Stub { name: "np.exp", builder: np_elementwise },
    // np.log(Tensor[d...]) → Tensor[d...]
    Stub { name: "np.log", builder: np_elementwise },
    // np.sqrt(Tensor[d...]) → Tensor[d...]
    Stub { name: "np.sqrt", builder: np_elementwise },
    // np.abs(Tensor[d...]) → Tensor[d...]
    Stub { name: "np.abs", builder: np_elementwise },
    // np.sin(Tensor[d...]) → Tensor[d...]
    Stub { name: "np.sin", builder: np_elementwise },
    // np.cos(Tensor[d...]) → Tensor[d...]
    Stub { name: "np.cos", builder: np_elementwise },
    // np.tanh(Tensor[d...]) → Tensor[d...]
    Stub { name: "np.tanh", builder: np_elementwise },
    // np.relu — not in numpy, but common alias
    Stub { name: "np.maximum", builder: np_maximum },
    // np.clip(Tensor[d...], min, max) → Tensor[d...]
    Stub { name: "np.clip", builder: np_clip },

    // --- Reductions ---
    // np.sum(Tensor[m,n]) → float  (without axis)
    Stub { name: "np.sum", builder: np_sum },
    // np.mean(Tensor[m,n]) → float  (without axis)
    Stub { name: "np.mean", builder: np_mean },
    // np.max — variadic with kwargs (axis, keepdims, etc.)
    Stub { name: "np.max", builder: np_variadic_reduce },
    // np.min — variadic with kwargs (axis, keepdims, etc.)
    Stub { name: "np.min", builder: np_variadic_reduce },
    // np.argmax(Tensor[d...]) → int
    Stub { name: "np.argmax", builder: np_argmax },

    // --- Linear algebra ---
    // np.matmul(Tensor[m,k], Tensor[k,n]) → Tensor[m,n]
    Stub { name: "np.matmul", builder: np_matmul },
    // np.dot — same as matmul for 2D
    Stub { name: "np.dot", builder: np_matmul },
    // np.transpose(Tensor[m,n]) → Tensor[n,m]
    Stub { name: "np.transpose", builder: np_transpose },

    // --- Shape manipulation ---
    // np.reshape(Tensor[d...], shape) → Tensor[d'...]
    Stub { name: "np.reshape", builder: np_reshape },
    // np.concatenate(list, axis) → Tensor[d...]
    Stub { name: "np.concatenate", builder: np_concatenate },
    // np.stack(list, axis) → Tensor[d...]
    Stub { name: "np.stack", builder: np_stack },
    // np.flatten(Tensor[d...]) → Tensor[?]
    Stub { name: "np.flatten", builder: np_flatten },

    // --- I/O ---
    // np.load(path) → Tensor[d...] (shape from file inspection)
    Stub { name: "np.load", builder: np_load },
    // np.save(path, arr) → None
    Stub { name: "np.save", builder: np_save },
];

// ── Builder functions ──

/// np.zeros(n) → Tensor[n]  or  np.zeros(m, n) → Tensor[m, n]
/// Registered as Unknown to accept variable arity (1 or 2 int args).
fn np_zeros(_checker: &mut Checker) -> Type {
    Type::Unknown
}

/// np.ones — variadic (1 or 2 args, plus optional kwargs like dtype)
fn np_ones(_checker: &mut Checker) -> Type {
    Type::Unknown
}

/// np.full(shape, fill_value) → Tensor[m, n]
fn np_full(checker: &mut Checker) -> Type {
    let m = fresh_nat(checker);
    let n = fresh_nat(checker);
    pure_fun(vec![fresh_type(checker), Type::Float], tensor(vec![m, n]))
}

/// np.eye(n) → Tensor[n, n]
fn np_eye(checker: &mut Checker) -> Type {
    let n = fresh_nat(checker);
    pure_fun(vec![Type::Int], tensor(vec![n.clone(), n]))
}

/// np.arange(n) → Tensor[n]
fn np_arange(checker: &mut Checker) -> Type {
    let n = fresh_nat(checker);
    pure_fun(vec![Type::Int], tensor(vec![n]))
}

/// np.linspace(start, stop, num) → Tensor[num]
fn np_linspace(checker: &mut Checker) -> Type {
    let n = fresh_nat(checker);
    pure_fun(vec![Type::Float, Type::Float, Type::Int], tensor(vec![n]))
}

/// np.empty(m, n) → Tensor[m, n]
fn np_empty(checker: &mut Checker) -> Type {
    let m = fresh_nat(checker);
    let n = fresh_nat(checker);
    pure_fun(vec![Type::Int, Type::Int], tensor(vec![m, n]))
}

/// np.random.randn(m, n) → Tensor[m, n]
/// Registered as Unknown to allow multiple calls with different dimensions.
fn np_random_randn(_checker: &mut Checker) -> Type {
    Type::Unknown
}

/// np.random.rand(m, n) → Tensor[m, n]
/// Registered as Unknown to allow multiple calls with different dimensions.
fn np_random_rand(_checker: &mut Checker) -> Type {
    Type::Unknown
}

/// np.random.uniform(low, high, size) → Tensor[d...]
fn np_random_uniform(checker: &mut Checker) -> Type {
    let d = fresh_nat(checker);
    pure_fun(vec![Type::Float, Type::Float, fresh_type(checker)], tensor(vec![d]))
}

/// np.random.normal(loc, scale, size) → Tensor[d...]
fn np_random_normal(checker: &mut Checker) -> Type {
    let d = fresh_nat(checker);
    pure_fun(vec![Type::Float, Type::Float, fresh_type(checker)], tensor(vec![d]))
}

/// np.random.seed(int) → None
fn np_random_seed(_checker: &mut Checker) -> Type {
    pure_fun(vec![Type::Int], Type::None)
}

/// np.random.permutation(n) → Tensor[n] (index permutation)
fn np_random_permutation(_checker: &mut Checker) -> Type {
    Type::Unknown
}

/// Element-wise: accepts Tensor or scalar, returns same type.
/// Registered as (Unknown) → Unknown to handle both np.log(tensor) and np.log(0.5).
fn np_elementwise(_checker: &mut Checker) -> Type {
    let a = Type::Unknown;
    pure_fun(vec![a], Type::Unknown)
}

/// np.maximum(Tensor[m,n], Tensor[m,n]) → Tensor[m,n]
fn np_maximum(checker: &mut Checker) -> Type {
    let m = fresh_nat(checker);
    let n = fresh_nat(checker);
    pure_fun(
        vec![tensor(vec![m.clone(), n.clone()]), tensor(vec![m.clone(), n.clone()])],
        tensor(vec![m, n]),
    )
}

/// np.clip(Tensor[m,n], min, max) → Tensor[m,n]
fn np_clip(checker: &mut Checker) -> Type {
    let m = fresh_nat(checker);
    let n = fresh_nat(checker);
    pure_fun(
        vec![tensor(vec![m.clone(), n.clone()]), Type::Float, Type::Float],
        tensor(vec![m, n]),
    )
}

/// np.sum(Tensor[d...]) → float — accepts any rank tensor
fn np_sum(_checker: &mut Checker) -> Type {
    pure_fun(vec![Type::Unknown], Type::Float)
}

/// np.mean — variadic with kwargs (axis, keepdims, etc.)
fn np_mean(_checker: &mut Checker) -> Type {
    Type::Unknown
}

/// Variadic reduction (np.max, np.min) — can take 1 or 2 positional args plus kwargs
fn np_variadic_reduce(_checker: &mut Checker) -> Type {
    Type::Unknown
}

/// np.argmax(Tensor[d...]) → int — accepts any rank tensor
fn np_argmax(_checker: &mut Checker) -> Type {
    pure_fun(vec![Type::Unknown], Type::Int)
}

/// np.matmul(Tensor[m,k], Tensor[k,n]) → Tensor[m,n]
fn np_matmul(checker: &mut Checker) -> Type {
    let m = fresh_nat(checker);
    let k = fresh_nat(checker);
    let n = fresh_nat(checker);
    pure_fun(
        vec![tensor(vec![m.clone(), k.clone()]), tensor(vec![k, n.clone()])],
        tensor(vec![m, n]),
    )
}

/// np.transpose(Tensor[m,n]) → Tensor[n,m]
fn np_transpose(checker: &mut Checker) -> Type {
    let m = fresh_nat(checker);
    let n = fresh_nat(checker);
    pure_fun(vec![tensor(vec![m.clone(), n.clone()])], tensor(vec![n, m]))
}

/// np.reshape(arr, shape) → Tensor[d'...]
fn np_reshape(checker: &mut Checker) -> Type {
    let _d = fresh_nat(checker);
    let m = fresh_nat(checker);
    let n = fresh_nat(checker);
    pure_fun(vec![fresh_type(checker), fresh_type(checker)], tensor(vec![m, n]))
}

/// np.concatenate(list, axis) → Tensor[d...]
fn np_concatenate(checker: &mut Checker) -> Type {
    let m = fresh_nat(checker);
    let n = fresh_nat(checker);
    pure_fun(vec![fresh_type(checker)], tensor(vec![m, n]))
}

/// np.stack(list, axis) → Tensor[d...]
fn np_stack(checker: &mut Checker) -> Type {
    let m = fresh_nat(checker);
    let n = fresh_nat(checker);
    pure_fun(vec![fresh_type(checker)], tensor(vec![m, n]))
}

/// np.flatten(arr) → Tensor[?]
fn np_flatten(checker: &mut Checker) -> Type {
    let d = fresh_nat(checker);
    pure_fun(vec![fresh_type(checker)], tensor(vec![d]))
}

/// np.load(path) → Tensor[d...] (actual shape may be inferred from file)
fn np_load(checker: &mut Checker) -> Type {
    let m = fresh_nat(checker);
    let n = fresh_nat(checker);
    pure_fun(vec![Type::Str], tensor(vec![m, n]))
}

/// np.save(path, arr) → None
fn np_save(_checker: &mut Checker) -> Type {
    pure_fun(vec![Type::Str, Type::Unknown], Type::None)
}
