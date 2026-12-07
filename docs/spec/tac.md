# Three-Address Code (TAC)

Purpose: defines the Three-Address Code (TAC) intermediate representation of the UPL compiler, how the type-checked AST lowers to TAC quadruples, and how TAC is formatted and prepared for optimization and JVM bytecode generation.

Reader: developers of the UPL compiler.

Updated: 2026-12-07.

This page has no `@doc:` tag of its own. TAC generation runs after type checking ([type-checking.md](type-checking.md)) in `src/tac/` (`mod.rs`, `tac.rs`, `lower.rs`, `display.rs`). It reads the AST ([items.md](items.md), [statements.md](statements.md), [expressions.md](expressions.md), [operations.md](operations.md)), the symbol table from `Resolver` ([symbol-table.md](symbol-table.md)), and the resolved types from `TypeChecker` ([type-checking.md](type-checking.md)).

Sections:

- [Definition](#definition)
- [Quadruple representation](#quadruple-representation)
- [Identifiers and retained types](#identifiers-and-retained-types)
- [Textual format](#textual-format)
- [AST-to-TAC lowering rules](#ast-to-tac-lowering-rules)
- [Optimization hooks](#optimization-hooks)
- [Test cases](#test-cases)
- [Design reasons](#design-reasons)

## Definition

### Intuition

An AST represents nested expressions and structured control flow (`if`, `while`, `for`, nested blocks). JVM bytecode, by contrast, is a flat sequence of simple instructions with jumps to labels.

**Three-Address Code (TAC)** bridges the two (Dragon Book, Section 6.2). It flattens every nested expression into a sequence of instructions with at most one operator and at most three addresses (`arg1`, `arg2`, `result`), and replaces structured control flow with labels, `goto`, and conditional jumps.

### Inputs and pipeline position

```text
AST (src/ast.rs)
  └─▶ Resolver (src/symbol/)          — results, symbols, symbol_by_span
        └─▶ TypeChecker (src/typeck/) — sym_types, sym_mut, fn_sigs
              └─▶ TacGen (src/tac/)   — TacProgram (flat Vec<Quad> per function)
                    └─▶ [optional TAC optimizer (src/opt.rs)]
                          └─▶ Jasmin backend (src/jasmin/) ──▶ <ClassName>.j, <ClassName>.class
```

TAC generation assumes both `Resolver` and `TypeChecker` succeeded with no errors.

### Scope of initial implementation (v1)

- **Covered in v1:** `int`, `bool`, and `str` values; local and module-level variables; unary and binary arithmetic, comparison, and short-circuit logical operators; single and multi-target assignments; `if`/`else` (statement and value forms) and `if` without `else`; `while`, `do ... while`, `loop`, `for` over `a..b`, `break`, and `continue`; top-level and nested functions (`param`, `call`, `return`); built-in `print`.
- **Deferred extensions:** structs, fields, methods, and arrays (extend `TacOp` with `LoadField`, `StoreField`, `LoadIndex`, `StoreIndex`, and allocation ops once scalar JVM execution works).

## Quadruple representation

Each TAC instruction is stored as a **quadruple** `(op, arg1, arg2, result)` inside a flat `Vec<Quad>` per function:

```rust
pub type LabelId = usize;
pub type TempId = usize;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Operand {
    Int(i32),
    Bool(bool),
    Str(String),
    Var(String),      // scope-unique internal variable name, e.g. `x_0`, `x_1`
    Temp(TempId),     // fresh compiler temporary: `t0`, `t1`, ...
    Label(LabelId),   // branch target: `L0`, `L1`, ...
    Func(String),     // function name for `Call`
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TacOp {
    // Copy
    Assign,                         // result = arg1
    // Unary
    Neg,                            // result = -arg1
    Not,                            // result = !arg1
    // Binary arithmetic (int -> int)
    Add, Sub, Mul, Div, Rem,        // result = arg1 op arg2
    // Binary comparisons (-> bool, represented as 0/1 on the JVM)
    Eq, Ne, Lt, Le, Gt, Ge,         // result = arg1 relop arg2
    // Control flow
    Label,                          // arg1: Label              ->  L0:
    Goto,                           // arg1: Label              ->  goto L0
    IfTrue,                         // arg1: cond, arg2: Label  ->  if arg1 goto L0
    IfFalse,                        // arg1: cond, arg2: Label  ->  ifFalse arg1 goto L0
    // Output and function calls
    Print,                          // arg1: value              ->  print arg1
    Param,                          // arg1: argument value     ->  param arg1
    Call,                           // arg1: Func, arg2: Int(argc), result: Option<Temp>
    Return,                         // arg1: Option<value>      ->  return [arg1]
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Quad {
    pub op: TacOp,
    pub arg1: Option<Operand>,
    pub arg2: Option<Operand>,
    pub result: Option<Operand>,
}
```

### Instruction layout

| `TacOp` | `arg1` | `arg2` | `result` | Textual form |
|:---|:---|:---|:---|:---|
| `Assign` | source | — | dest (`Var` or `Temp`) | `x_0 = t0` |
| `Neg` / `Not` | operand | — | dest (`Temp`) | `t0 = -x_0` / `t0 = !b_0` |
| `Add` `Sub` `Mul` `Div` `Rem` | left | right | dest (`Temp`) | `t0 = a_0 + b_0` |
| `Eq` `Ne` `Lt` `Le` `Gt` `Ge` | left | right | dest (`Temp`) | `t0 = a_0 < b_0` |
| `Label` | `Label(id)` | — | — | `L0:` |
| `Goto` | `Label(id)` | — | — | `goto L0` |
| `IfTrue` | cond | `Label(id)` | — | `if t0 goto L0` |
| `IfFalse` | cond | `Label(id)` | — | `ifFalse t0 goto L0` |
| `Print` | value | — | — | `print x_0` |
| `Param` | argument | — | — | `param t0` |
| `Call` | `Func(name)` | `Int(argc)` | `Some(Temp)` or `None` (`Void`) | `t1 = call add, 2` or `call foo, 0` |
| `Return` | `Some(val)` or `None` | — | — | `return t0` or `return` |

### Program and function containers

```rust
#[derive(Debug, Clone)]
pub struct TacFunction {
    pub name: String,
    pub params: Vec<(String, Ty)>,             // unique parameter names and types in order
    pub ret_ty: Ty,                            // `Ty::Void` when no `-> Type`
    pub var_types: HashMap<String, Ty>,        // every unique local var (params, lets, for vars) -> Ty
    pub var_symbols: HashMap<String, SymbolId>,// unique local var name -> SymbolId in Resolver::symbols
    pub temp_types: Vec<Ty>,                   // indexed by TempId -> Ty
    pub quads: Vec<Quad>,
}

#[derive(Debug, Clone)]
pub struct TacProgram {
    pub globals: Vec<(String, Ty)>,               // module-level const / static / top-level let
    pub global_symbols: HashMap<String, SymbolId>,// unique global name -> SymbolId in Resolver::symbols
    pub init_quads: Vec<Quad>,                    // module-level initializer instructions
    pub init_temp_types: Vec<Ty>,
    pub functions: Vec<TacFunction>,
}
```

## Identifiers and retained types

### Scope-unique variable names

Two variables named `x` declared in different scopes (for example, a parameter `x` and a shadowed `let x` inside a block, or two `let x` declarations in sibling blocks) must not share the same TAC identifier.

Because `Resolver` links every use to its unified `SymbolId` (`Res::Symbol(id)`), `TacGen` assigns each declaration a unique internal name keyed by `SymbolId`:

- **Local bindings (`Parameter`, `StmtKind::Declaration`, `StmtKind::For`):** Keyed by `SymbolId` in `local_names: HashMap<SymbolId, String>`. Each declaration receives `<source_name>_<counter>` (such as `x_0`, `x_1`), and `var_symbols` records the reverse mapping back to `SymbolId`. At every `ExprKind::Ident`, `TacGen` reads `Res::Symbol(id)` from `resolver.results[&expr.span]` and emits `Operand::Var(local_names[&id])`.
- **Module-level variables (`Const`, `Static`, top-level `Let`):** Keyed by `SymbolId` in `global_names: HashMap<SymbolId, String>` (for example `g_<name>_<id>`), with the reverse mapping stored in `global_symbols`.
- **Nested functions:** Because nested functions in UPL cannot capture outer locals (see [Function boundary](symbol-table.md#function-boundary)), each nested `fn` is lifted into `TacProgram.functions` under a unique name keyed by its `SymbolId` (such as `<outer>$<inner>_<id>`).

### Retained type information

Backend code generation needs the type of every operand (for example, selecting `int`, `bool`, or `str` print formatting and building function signatures):

- Literal operands carry their type directly (`Int` -> `Ty::Int`, `Bool` -> `Ty::Bool`, `Str` -> `Ty::Str`).
- Every `Operand::Var(name)` has its `Ty` stored in `TacFunction.var_types` or `TacProgram.globals` (copied from `TypeChecker.sym_types`).
- Every `Operand::Temp(id)` records its `Ty` in `TacFunction.temp_types[id]` when allocated by `new_temp(ty)`.

## Textual format

`TacProgram` and `Quad` implement textual formatting (`Display`) so TAC can be printed with a CLI flag (such as `--tac`) or written to a `.tac` file.

### Example

UPL source:

```text
fn main() {
    let x: int = 2;
    let mut sum: int = 0;
    for i in 0 .. 5 {
        let x: int = i * 2;
        sum = sum + x;
    }
    print(sum + x);
}
```

Exported textual TAC:

```text
fn main() -> void:
    x_0 = 2
    sum_1 = 0
    i_2 = 0
    t0 = 5
L0:
    t1 = i_2 < t0
    ifFalse t1 goto L2
    t2 = i_2 * 2
    x_3 = t2
    t3 = sum_1 + x_3
    sum_1 = t3
L1:
    t4 = i_2 + 1
    i_2 = t4
    goto L0
L2:
    t5 = sum_1 + x_0
    print t5
    return
```

Notice that the outer `x` (`x_0`) and the inner block's `x` (`x_3`) remain distinct even after blocks are flattened into a single instruction list.

## AST-to-TAC lowering rules

`TacGen` keeps per-function counters (`next_temp`, `next_label`, `next_var`) and a loop-target stack `loop_stack: Vec<(LabelId, LabelId)>` storing `(continue_label, break_label)`.

### Expressions (`gen_expr(&mut self, expr: &Expr) -> Option<Operand>`)

Expressions with type `Ty::Void` or `Ty::Never` return `None`; value-producing expressions return `Some(Operand)`.

| AST `Expr` | Lowering rule |
|:---|:---|
| `Expr::Lit(Int(raw))` | Parse `i32` and return `Some(Operand::Int(n))`. (Handles `-2147483648` directly under `Unary(Neg, Lit(Int(_)))`.) |
| `Expr::Lit(Bool(b))` | Return `Some(Operand::Bool(*b))`. |
| `Expr::Lit(Str(s))` | Return `Some(Operand::Str(s.clone()))`. |
| `Expr::Path(p)` | Look up `resolver.results[&p.pos]` and return `Some(Operand::Var(name))` from `local_names` or `global_names`. |
| `Expr::Unary(Neg \| Not, e)` | Evaluate `v = gen_expr(e)`. Allocate `t = new_temp(ty)`, emit `Neg`/`Not` into `t`, return `Some(t)`. |
| `Expr::Binary(l, op, r)` (arithmetic & comparisons) | Evaluate `lv = gen_expr(l)` then `rv = gen_expr(r)` (left to right). Allocate `t` (`Int` or `Bool`), emit quad `t = lv op rv`, return `Some(t)`. |
| `Expr::Binary(l, And, r)` | Short-circuit lowering (see below). |
| `Expr::Binary(l, Or, r)` | Short-circuit lowering (see below). |
| `Expr::Block(b)` | Lift any nested `Stmt::Item(Function)` into `TacProgram.functions`, lower `b.stmts` in order, then return `b.tail` lowered if present (else `None`). |
| `Expr::If(cond, then_b, else_opt)` | Emit conditional jump and labels (see below). |
| `Expr::Call(callee, args)` | Built-in `print`: evaluate `arg`, emit `Print(arg)`, return `None`. User function: evaluate **all** argument expressions first into operands (so nested calls such as `f(g(1), h(2))` never interleave `Param` quads), then emit `Param` for each argument in order, allocate `t` if `ret_ty != Void`, emit `Call(fn_name, argc, t)`, return `t`. |
| `Expr::Return(opt)` | Evaluate `opt` if `Some`, emit `Return(val)`, return `None`. |

#### Short-circuit `&&` and `||`

Logical operators do not evaluate the right operand when the left operand determines the result (Dragon Book, Section 6.6):

`l && r`:

```text
    t_res = false
    <lv = gen_expr(l)>
    ifFalse lv goto L_end
    <rv = gen_expr(r)>
    t_res = rv
L_end:
```

`l || r`:

```text
    t_res = true
    <lv = gen_expr(l)>
    if lv goto L_end
    <rv = gen_expr(r)>
    t_res = rv
L_end:
```

#### `if` / `else` and `if` without `else`

- **`if cond { then } else { else }`** (value form allocates `t_res`; statement form omits `t_res`):

```text
    <c = gen_expr(cond)>
    ifFalse c goto L_else
    <tv = gen_expr(then)>
    t_res = tv               // value form only
    goto L_end
L_else:
    <ev = gen_expr(else)>
    t_res = ev               // value form only
L_end:
```

- **`if cond { then }`** (statement form):

```text
    <c = gen_expr(cond)>
    ifFalse c goto L_end
    <gen_expr(then)>
L_end:
```

- **`if cond { then }`** (value form, type `bool`, yields `false` when `cond` is false per [If](expressions.md#if)):

```text
    t_res = false
    <c = gen_expr(cond)>
    ifFalse c goto L_end
    <tv = gen_expr(then)>
    t_res = tv
L_end:
```

### Statements (`gen_stmt(&mut self, stmt: &Stmt)`)

| AST `Stmt` | Lowering rule |
|:---|:---|
| `StmtKind::Declaration(l)` | Evaluate `v = gen_expr(&l.value)`, look up `sym_id = resolver.symbol_by_span[&l.span]`, register unique var name with `var_types[name] = sym_types[&sym_id]` and `var_symbols[name] = sym_id`, emit `Assign(v -> var)`. |
| `Stmt::Assign(targets, values)` | If `targets.len() == 1`, evaluate `values[0]` and emit `Assign` into `targets[0]`. If `targets.len() > 1`, evaluate **all** `values` into fresh temporaries first, then emit `Assign` into each target left to right so `a, b = b, a;` swaps correctly (see [Assignment](statements.md#assignment)). |
| `Stmt::While(cond, body)` | Push `(L_start, L_end)` onto `loop_stack`; emit `L_start:`, eval `cond`, `ifFalse c goto L_end`, lower `body`, `goto L_start`, `L_end:`; pop `loop_stack`. |
| `Stmt::DoWhile(body, cond)` | Push `(L_cond, L_end)` onto `loop_stack`; emit `L_start:`, lower `body`, `L_cond:`, eval `cond`, `if c goto L_start`, `L_end:`; pop `loop_stack`. |
| `Stmt::Loop(body)` | Push `(L_start, L_end)`; emit `L_start:`, lower `body`, `goto L_start`, `L_end:`; pop. |
| `Stmt::For(var, span, iter, body)` | For `Expr::Range(start, end)`: bind unique `var` (`Ty::Int`), emit `var = start`, evaluate `end` once and snapshot it into a fresh temp `t_end = end` (so mutating a bound variable inside the loop does not alter the limit); push `(L_step, L_end)`; emit `L_cond:`, `t_cmp = var < t_end`, `ifFalse t_cmp goto L_end`, lower `body`, `L_step:`, `t_next = var + 1`, `var = t_next`, `goto L_cond`, `L_end:`; pop. |
| `Stmt::Break` | Emit `Goto(break_label)` from the top of `loop_stack`. |
| `Stmt::Continue` | Emit `Goto(continue_label)` from the top of `loop_stack`. |
| `Stmt::Semi(e)` / `Stmt::Expr(e)` | Call `gen_expr(e)` and ignore the returned operand. |
| `Stmt::Item(ItemKind::Function(v))` | Lower the lifted nested function into `TacProgram.functions`. |
| `Stmt::Empty` | No-op. |

#### Function returns

- If a function has a non-`Void` return type and its body ends with a tail value `v`, `TacGen` emits `Return(Some(v))`.
- If a function has return type `Void` and its last quad is not already `Return`, `TacGen` appends `Return(None)` so the JVM assembler always ends `void` methods with a `return` instruction.

#### `do ... while`

`Stmt::DoWhile(body, cond)` lowers with the condition check after the body and `continue` jumping to `L_cond`:

```text
L_start:
    <gen_expr(body)>
L_cond:                      // continue target
    <c = gen_expr(cond)>
    if c goto L_start
L_end:                       // break target
```

## Optimization hooks

An optional optimization pass (`fn optimize(program: &mut TacProgram)`) runs on `TacFunction.quads` **before** JVM bytecode generation so the compiler can export both "TAC before optimization" and "TAC after optimization". The flat quadruple list directly supports:

- **Constant folding and propagation:** Replace `t0 = 2 + 3` with `t0 = 5`, fold `ifFalse true goto L` (delete) and `ifFalse false goto L` (replace with `goto L`), and substitute known constant variables/temps within a basic block.
- **Algebraic simplification:** `x + 0 -> x`, `x - 0 -> x`, `x * 1 -> x`, `x * 0 -> 0`, `!!b -> b`.
- **Copy propagation:** Replace uses of `t1` after `t1 = x_0` with `x_0` when `x_0` is not reassigned in between.
- **Dead code and unused temporary elimination:** Remove assignments to temporaries that are never read, and drop unreachable instructions after `goto` or `return` up to the next `Label`.
- **Jump and label cleanup:** Remove `goto L` immediately followed by `L:`, collapse jump-to-jump chains (`goto L1` where `L1: goto L2`), and drop unreferenced labels.

## Test cases

Tests for TAC generation must cover at least these cases:

- **Expressions and precedence:** `1 + 2 * 3` generates multiplication into a temporary before addition; unary `-` and `!` emit `Neg` / `Not`.
- **Short-circuit logic:** `a && b` and `a || b` emit conditional jumps skipping evaluation of `b`.
- **Scope-distinct names:** Shadowed variables (`let x: int = 1; { let x: int = 2; print(x); } print(x);`) produce distinct TAC names (`x_0` vs `x_1`) and reference the right one in each `print`.
- **Single and swap assignment:** `x = x + 1;` updates `x_0`; `a, b = b, a;` evaluates both RHS values into temporaries before storing.
- **`if` / `else` and `if` without `else`:** Statement `if`, value `if/else`, and `bool`-valued `if` without `else` emit correct labels, jumps, and result temporary assignments.
- **Loops and jumps:** `while`, `loop`, and `for i in 0..n` emit expected labels and back-edges; `break` jumps to `L_end` and `continue` in `for` jumps to `L_step` (incrementing `i` before re-checking `i < end`).
- **Functions and `print`:** Function calls emit `Param` + `Call`; `return` emits `Return`; `print(x)` emits `Print` with `x`'s type retained in `var_types` / `temp_types`.
- **Textual export:** Exporting TAC produces valid, readable text with all quadruples and labels in execution order.

## Design reasons

- **Explicit `Quad { op, arg1, arg2, result }` struct.** Matches Dragon Book Section 6.2 directly, makes textual and tabular reporting trivial, and keeps TAC optimization passes uniform because every pass inspects one `Vec<Quad>`.
- **Scope-unique names derived from `Resolver` identities.** Keying every local, global, and nested function by its `SymbolId` eliminates lexical scopes from TAC completely: optimization passes and backend slot allocation never need to track block nesting.
- **Retained type tables on `TacFunction`.** Carrying `var_types` and `temp_types` alongside `quads` gives bytecode generation the exact type of every operand (needed for JVM descriptors, stack slots, and `PrintStream.println` overloads) without querying the AST again.
- **Symbolic labels (`LabelId`).** Separating TAC optimization from bytecode emission lets TAC optimizations delete or rewrite instructions freely; the Jasmin backend emits symbolic labels directly and `jasmin.jar` resolves jump offsets during assembly (see [Jasmin backend](jasmin.md#basic-block-decoding)).
- **Lifting nested functions.** Because UPL nested functions do not capture outer locals, lifting them to top-level `TacFunction` entries reuses the exact same `Param`/`Call`/`Return` lowering as ordinary functions.

Since: 2026-12-06
