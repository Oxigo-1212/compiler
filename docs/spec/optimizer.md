# TAC optimizer

Purpose: defines the Three-Address Code (TAC) optimization phase that transforms a `TacProgram` before JVM bytecode assembly.

Reader: developers of the UPL compiler.

Updated: 2026-12-07.

This page has no `@doc:` tag of its own. Optimization runs between TAC generation ([tac.md](tac.md)) and Jasmin bytecode generation ([jasmin.md](jasmin.md)). It mutates `TacProgram` in place, preserving observable runtime behavior while reducing instruction count and local variable slots.

Sections:

- [Definition](#definition)
- [Pass 1: Constant folding and algebraic simplification](#pass-1-constant-folding-and-algebraic-simplification)
- [Pass 2: Local propagation and common subexpression elimination](#pass-2-local-propagation-and-common-subexpression-elimination)
- [Pass 3: Control-flow simplification](#pass-3-control-flow-simplification)
- [Pass 4: Global liveness analysis and dead code elimination](#pass-4-global-liveness-analysis-and-dead-code-elimination)
- [Post-pass: Slot compaction](#post-pass-slot-compaction)
- [Before and after example](#before-and-after-example)
- [CLI integration](#cli-integration)
- [Test cases](#test-cases)
- [Design reasons](#design-reasons)

## Definition

### Intuition

TAC generated directly from the AST ([tac.md](tac.md)) emits fresh temporaries for every subexpression, copies values through intermediate locals, and keeps branches whose conditions may be statically known. The optimizer simplifies those quadruples before the assembler allocates local slots or emits bytecode, shrinking both `.class` code size and `max_locals`.

### Pipeline position

```text
AST (src/ast.rs)
  └─▶ Resolver (src/symbol/)
        └─▶ TypeChecker (src/typeck/)
              └─▶ TacGen (src/tac/)
                    └─▶ opt::optimize (src/opt.rs)
                          └─▶ Jasmin backend (src/jasmin/) ──▶ <ClassName>.j, <ClassName>.class
```

### Fixed-point driver

`opt::optimize(&mut TacProgram)` collects the set of module global names (`program.globals`) and runs `optimize_quads` independently on:

1. `program.init_quads` (module global initializers for `<clinit>`), when non-empty.
2. Each `TacFunction` in `program.functions`.

Inside `optimize_quads`, four passes run repeatedly in a fixed-point loop until a full round makes no changes:

```text
loop {
    changed = false
    changed |= fold_and_simplify(quads)          // Pass 1
    changed |= propagate_and_cse(quads, globals) // Pass 2
    changed |= simplify_cfg(quads)               // Pass 3
    changed |= liveness_dce(quads, globals)      // Pass 4
    if !changed { break }
}
compact_slots(quads, temp_types, locals)         // Post-pass
```

Because each pass strictly simplifies expressions, replaces uses with simpler operands, or removes instructions/labels, the loop terminates in a small finite number of iterations (typically 2–4).

### Storage abstraction (`Place`)

Propagation and liveness index assignable locations using `Place`:

```rust
enum Place {
    Temp(TempId),
    Var(String),
}
```

A `Place::Var(name)` is classified as a **global** when `name` is in `program.globals`. Globals receive conservative treatment across `Call` instructions and dead-store elimination.

## Pass 1: Constant folding and algebraic simplification

`fold_and_simplify` performs a single linear sweep over the quadruple list and rewrites each quad independently.

### Self-assignment elimination

Any `Assign` quad with identical source and destination (`x = x`) is deleted.

### Constant branch folding

Conditional jumps on a boolean literal are resolved immediately:

| Original quad | Condition | Rewritten form |
|:---|:---|:---|
| `ifTrue true goto L` | Always taken | `goto L` |
| `ifTrue false goto L` | Never taken | *(deleted)* |
| `ifFalse false goto L` | Always taken | `goto L` |
| `ifFalse true goto L` | Never taken | *(deleted)* |

### Constant expression folding

When all operands of a unary or binary operation are literals, the quad is replaced by `dest = <literal>`:

- **Unary:** `Neg` on `Int(n)` uses `n.wrapping_neg()`; `Not` on `Bool(b)` yields `!b`.
- **Integer arithmetic:** `Add`, `Sub`, `Mul`, `Div`, `Rem` use 32-bit wrapping operations (`wrapping_add`, `wrapping_sub`, `wrapping_mul`, `wrapping_div`, `wrapping_rem`) to match JVM `int` semantics (including `i32::MIN.wrapping_neg() == i32::MIN` and `i32::MIN.wrapping_div(-1) == i32::MIN`).
- **Division-by-zero guard:** `Div` and `Rem` are **not** folded when the right-hand operand is `0`, preserving runtime `ArithmeticException`.
- **Comparisons:** `Eq`, `Ne`, `Lt`, `Le`, `Gt`, `Ge` fold on `Int` pairs; `Eq` and `Ne` also fold on `Bool` and `Str` pairs.

### Algebraic identities

Rewrites that hold for every runtime value of `x` without changing trapping behavior:

| Pattern | Result | Notes |
|:---|:---|:---|
| `x + 0`, `0 + x`, `x - 0` | `x` | Additive identity |
| `x - x` | `0` | Self-subtraction |
| `x * 1`, `1 * x`, `x / 1` | `x` | Multiplicative identity |
| `x * 0`, `0 * x`, `x % 1` | `0` | Absorbing zero / mod 1 |
| `x == x`, `x <= x`, `x >= x` | `true` | Reflexive comparison |
| `x != x`, `x < x`, `x > x` | `false` | Irreflexive comparison |

`0 / x` and `x / x` are intentionally **not** folded because `x` may be `0` at runtime.

## Pass 2: Local propagation and common subexpression elimination

`propagate_and_cse` tracks two maps local to the current basic block:

- `env: HashMap<Place, Operand>` — maps a `Place` to a known constant or equivalent `Place` from an earlier `Assign`.
- `avail: Vec<(TacOp, Operand, Option<Operand>, Place)>` — records pure expressions `(op, arg1, arg2)` already computed in the current block and the `Place` holding the result.

### Basic-block boundaries

- On `TacOp::Label`: clear `env` and `avail` before continuing (incoming control-flow edges may carry different values).
- On `Goto`, `IfTrue`, `IfFalse`, `Return`: substitute `arg1`/`arg2` using `env` first, then clear `env` and `avail`.

### Invalidation rules

Whenever a `Place` `def` is overwritten (`invalidate_place`):

1. Remove `def` from `env`, **and** remove every entry `(k, v)` whose value `v` equals `def`. This preserves correctness for swaps (`t1 = a; a = b; b = t1` invalidates `t1 -> a` when `a` is written).
2. Remove every entry in `avail` whose result, `arg1`, or `arg2` equals `def`.

On `TacOp::Call`:

1. Remove every `env` entry whose key or value is a module global, and every `avail` entry referencing a global in its result or operands (a callee may read or mutate any global).
2. If the call writes `result = Some(dest)`, call `invalidate_place(dest)`.

### Local CSE matching

For pure unary/binary ops (`Neg`, `Not`, arithmetic, comparisons):

1. Substitute `arg1` and `arg2` via `env`.
2. Search `avail` for an entry with the same `op` and equal `(arg1, arg2)`, also accepting swapped operands `(arg2, arg1)` for commutative operators (`Add`, `Mul`, `Eq`, `Ne`).
3. On a hit returning `prev`: rewrite the quad to `dest = prev`, invalidate `dest`, and record `dest -> prev` in `env`.
4. On a miss: invalidate `dest`, then insert `(op, arg1, arg2, dest)` into `avail` **only if** `dest` does not appear in `arg1` or `arg2` (preventing stale CSE entries for self-updates such as `x = x + 1`).

## Pass 3: Control-flow simplification

`simplify_cfg` applies four structural CFG cleanups in order:

1. **Jump threading:** maps any `Label(L1)` immediately followed by `Label(L2)` or `Goto(L2)` (`L1 != L2`) to `L2`, resolves chains transitively with a cycle-detection `seen` set (so empty infinite loops `L0: goto L0` terminate safely), and rewrites targets of `Goto`, `IfTrue`, and `IfFalse`.
2. **Fallthrough jump removal:** deletes any `Goto(L)` immediately followed by `Label(L)`.
3. **Reachability pruning:** builds `label_pos` and successor edges (`Goto` -> target; `Return` -> none; `IfTrue`/`IfFalse` -> target and `i + 1`; all other quads -> `i + 1`), runs BFS from instruction index `0`, and drops every unreachable quad (including dead code after `goto`/`return` and pruned `if`/`else` branches).
4. **Unused label stripping:** deletes any `TacOp::Label(id)` not targeted by any surviving `Goto`, `IfTrue`, or `IfFalse`. Removing dead labels merges adjacent basic blocks on the next fixed-point iteration.

## Pass 4: Global liveness analysis and dead code elimination

`liveness_dce` implements backward dataflow liveness analysis (Dragon Book §9.2) over the instruction-level CFG.

### Dataflow equations

For each instruction `i` with control-flow successors `succ(i)`:

```text
OUT[i] = ⋃_{s ∈ succ(i)} IN[s]
IN[i]  = use[i] ∪ (OUT[i] − def[i])
```

- `use[i]` contains every `Place` appearing in `arg1` or `arg2`.
- `def[i]` is `result` when it is a `Place`.
- The solver iterates backward (`n - 1` down to `0`) until neither `IN` nor `OUT` changes for any instruction.

### Elimination rules

After convergence, each instruction `i` is filtered as follows:

- **Pure instructions** (`Assign`, `Neg`, `Not`, `Add`, `Sub`, `Mul`, comparisons, plus `Div`/`Rem` when `arg2` is a non-zero `Operand::Int`): if `def` is **not** a module global and `def ∉ OUT[i]`, delete instruction `i`.
- **`TacOp::Call`:** never deleted (calls may have side effects), but if `result = Some(dest)` is non-global and `dest ∉ OUT[i]`, clear `q.result = None` so the assembler discards the unused return value with `pop` instead of allocating a dead local slot.
- **All other instructions** (`Print`, `Param`, `Return`, `Label`, `Goto`, `IfTrue`, `IfFalse`, writes to globals, potentially trapping `Div`/`Rem`): always kept.

## Post-pass: Slot compaction

Once the fixed-point loop terminates, `compact_slots` shrinks the metadata consumed by the Jasmin backend ([jasmin.md](jasmin.md#type-descriptors-and-local-slot-mapping)):

1. Collect all surviving `TempId`s in sorted order (`BTreeSet`) and remap them densely to `0..k`, rebuilding `temp_types` in the same order.
2. For functions, prune `var_types` to retain only parameters (`func.params`) and locals actually referenced in the surviving quads. Parameters are always preserved so JVM method descriptors and caller argument passing stay intact.

## Before and after example

Input ([05_optimizable.upl](../../tests/tac/05_optimizable.upl)):

```upl
fn main() {
    let x: int = 2 + 3 * 4;
    let y: int = x + 0;
    let z: int = y * 1;
    let zero: int = z * 0;
    let unused: int = 99 + 1;

    if true {
        print(z + zero);
    } else {
        print(unused);
    }
}
```

### Before optimization (19 quads, 7 temps, 5 locals)

```text
fn main() -> void:
    t0 = 3 * 4
    t1 = 2 + t0
    x_0 = t1
    t2 = x_0 + 0
    y_1 = t2
    t3 = y_1 * 1
    z_2 = t3
    t4 = z_2 * 0
    zero_3 = t4
    t5 = 99 + 1
    unused_4 = t5
    ifFalse true goto L0
    t6 = z_2 + zero_3
    print t6
    goto L1
L0:
    print unused_4
L1:
    return
```

### After optimization (2 quads, 0 temps, 0 locals)

```text
fn main() -> void:
    print 14
    return
```

In the assembled `.class` file, `main`'s `max_locals` drops from `13` (`args` + 5 locals + 7 temps) to `1` (`args` only), while JVM execution produces the same output (`14`).

## CLI integration

Optimization is controlled by `-O` / `--opt` in [main.rs](../../src/main.rs):

- **`compiler file.upl --tac`** — prints unoptimized TAC.
- **`compiler file.upl --tac --opt`** (or **`-O`**) — prints optimized TAC.
- **`compiler file.upl --opt -o Out.class`** — optimizes TAC before emitting `Out.class`.

## Test cases

Unit tests live in `src/opt.rs` (`opt::tests`):

- **`collapses_05_optimizable_to_print_14`:** verifies [05_optimizable.upl](../../tests/tac/05_optimizable.upl) reduces to `[print 14, return]`, compacts `temp_types` and `var_types` to empty, and prints `14` on the JVM.
- **`eliminates_common_subexpressions`:** verifies commutative CSE (`a + b` and `b + a`) reduces quad count and produces the expected JVM output (`14`).
- **`preserves_semantics_across_all_tac_samples`:** compiles all five programs in `tests/tac/` both unoptimized and optimized, executes every pair on the JVM, and asserts identical `stdout`.

## Design reasons

- **TAC-level optimization over AST-only optimization.** Optimizing quadruples simplifies compiler-generated artifacts invisible at the AST level (intermediate temporaries, copy chains, jump-to-jump chains, dead labels, unused call destinations) while keeping the AST and diagnostic spans untouched.
- **Iterative fixed-point loop.** Passes unlock one another: constant propagation feeds constant folding, folding eliminates branches, CFG cleanup drops dead blocks and unused labels (merging basic blocks), and merged blocks expose further propagation and dead code.
- **Global liveness over simple use-counting.** Counting uses misses dead values in loops or dead overwrites (`x = 1; x = 2;`). Backward dataflow liveness handles loops and branching paths accurately while remaining concise (~45 lines).
- **JVM-exact arithmetic and trapping preservation.** Using 32-bit `wrapping_*` operations and refusing to fold or eliminate divisions by zero or unknown divisors guarantees optimized `.class` files agree with unoptimized execution on overflow and error edge cases.
- **No modifications required to `TacProgram` or `Assembler`.** Operating directly on existing `Quad`, `temp_types`, and `var_types` structures keeps optimization strictly optional (`--opt`) and completely decoupled from bytecode encoding.

Since: 2026-12-06
