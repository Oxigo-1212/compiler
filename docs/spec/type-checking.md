# Type checking

Purpose: defines the type system of UPL, the type-checking rules applied after name resolution, and the type tables passed to intermediate code generation (TAC).

Reader: developers of the UPL compiler frontend.

Updated: 2026-12-07.

This page has no `@doc:` tag of its own. Type checking is implemented in `src/typeck/` (`mod.rs`, `typeck.rs`, `items.rs`, `expr.rs`) and runs after name resolution. It reads the AST ([items.md](items.md), [statements.md](statements.md), [expressions.md](expressions.md), [operations.md](operations.md), [types.md](types.md)) together with the links produced by `Resolver` ([symbol-table.md](symbol-table.md)).

Sections:

- [Definition](#definition)
- [Internal type representation](#internal-type-representation)
- [Outputs](#outputs)
- [Two-pass checking order](#two-pass-checking-order)
- [Checking rules](#checking-rules)
- [Error recovery and `Ty::Err`](#error-recovery-and-tyerr)
- [Test cases](#test-cases)
- [Design reasons](#design-reasons)

## Definition

### Intuition

Name resolution ([symbol-table.md](symbol-table.md)) answers **which declaration** each name refers to. Type checking answers **whether each operation is valid for the types of its inputs** and records the resolved type of every declaration and item so later phases (TAC generation and JVM bytecode generation) can emit typed instructions.

Type checking does not perform lexical scope lookup again. Whenever it encounters a name (`ExprKind::Ident`), it reads the link already recorded in `Resolver.results`.

### Responsibilities

| Checked by type checking | Examples |
| :--- | :--- |
| Variable and item initializers | `let x: int = true;` (error: expected `int`, found `bool`) |
| Assignments | Count match (`a, b = 1`), assignable place (`f() = 1`), mutability (`x = 2` on immutable `let`), target/value type match |
| Unary and binary operators | `1 + true`, `!3`, `true < false` |
| Branch and loop conditions | `if 1 { }`, `while "hi" { }`, `for i in true { }` |
| `if` without `else` as a value | `let x: int = if c { 1 };` (error: must be `bool` or have `else`) |
| Function calls, arguments, and `return` | Wrong argument count or type, returning `bool` from `-> int` |
| Loop control flow | `break;` or `continue;` outside any loop |
| Built-in `print` | Argument count and printable type (`int`, `bool`, `str`) |
| Arrays | Size-0 array type `[int, 0]`, homogeneous element types, `int` index in `a[i]` |

### What it does not do

| Not its job | Done by | Reason |
| :--- | :--- | :--- |
| Lexical scope lookup and shadowing | Name resolution (`src/symbol/`) | Already resolved into `Resolver.results` and `Resolver.symbols`. |
| Temporaries, labels, and control-flow jumps | TAC generation (`src/tac/`) | Operates on a type-checked AST and type tables. |

## Internal type representation

Type checking lowers each AST `Type` ([types.md](types.md#type)) into a resolved internal type `Ty`:

```rust
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ty {
    Int,                    // `int` (32-bit signed integer)
    Bool,                   // `bool`
    Str,                    // `str`
    Void,                   // absence of a value (statements, loops, `fn` without `-> Type`)
    Never,                  // diverging expression (`return`); compatible with any expected type
    Range,                  // `a .. b` where both bounds are `Int`; valid as `for` iterable
    Array(Box<Ty>, u64),    // fixed-size array `[T, N]` with `N > 0`
    Err,                    // poison type for already-reported errors
}
```

- **`Void` vs `Never`:** `Void` means an expression or function produces no value and cannot be used where a value is required (such as `let x: int = f();` when `f` has no `-> Type`). `Never` is the type of `return` expressions, which transfer control away and therefore unify with any expected type (so `let x: int = if c { 1 } else { return 0; };` is valid).
- **`Range`:** `a .. b` checks that `a` and `b` have type `Int` and produces `Ty::Range`. A `Range` is accepted as the iterable of a `for` loop and is not a general value type.
- **`Err`:** Returned whenever a name resolved to `Res::Err` or a type error was already recorded, preventing cascading errors (see [Error recovery and `Ty::Err`](#error-recovery-and-tyerr)).

### Supporting metadata types

```rust
#[derive(Debug, Clone)]
pub struct FnSig {
    pub params: Vec<Ty>,
    pub ret: Ty, // `Ty::Void` when `Function.return_type` is `None`
}
```

## Outputs

`TypeChecker` borrows the resolved symbol table from `Resolver` (`&Resolver`) and keys all output tables by `SymbolId` so TAC generation and log writers can read them without re-checking the AST:

```rust
pub struct TypeChecker<'a> {
    resolver: &'a Resolver,

    // Permanent outputs for TAC, code generation, and logging:
    pub sym_types: HashMap<SymbolId, Ty>,    // local, param, const, static, or top-level let -> Ty
    pub sym_mut: HashMap<SymbolId, bool>,    // SymbolId -> true if `mut`
    pub fn_sigs: HashMap<SymbolId, FnSig>,   // top-level and nested fn -> signature
    pub errors: Vec<TypeError>,              // converted to CompileError::Type in src/error.rs

    // Walk context (active only while checking items and functions):
    current_ret: Option<Ty>,                 // expected return type of the enclosing fn
    loop_depth: usize,                       // nesting depth of `while` / `do ... while` / `loop` / `for`
}
```

- **Declaration lookup:** Because `Resolver` populates `symbol_by_span: HashMap<Span, SymbolId>` for every declaration, `TypeChecker` looks up any function, global, parameter, local, or `for` variable's `SymbolId` directly from its declaration `Span`.
- **Node-level error spans:** `Type`, `Expr`, `Stmt`, and `Block` each store their own `span: Span` property in `src/ast.rs`. Diagnostics report errors directly at the offending node (`ty.span`, `stmt.span`, `expr.span`) without a fallback `current_span` register.

## Two-pass checking order

Because items in a module may refer to each other in any order (for example, `fn main()` calling `fn add()` defined below it), `TypeChecker::check(&mut self, items: &[ItemKind])` runs in two passes:

1. **Pass 1 — Collect declarations and signatures (`collect_items`):**
   - **Functions (`ItemKind::Function`):** Look up `id = resolver.symbol_by_span[&func.span]`, lower parameter types and optional return type (`None` becomes `Ty::Void`), and store the signature in `fn_sigs[id]`.
   - **Module variables (`ItemKind::Const`, `Static`, `Let`):** Look up `id = resolver.symbol_by_span[&l.span]`, lower `l.tpe` into `sym_types[id]`, and record mutability in `sym_mut[id]` (`Const` is always `false`).
2. **Pass 2 — Check bodies and initializers (`check_item`):**
   - **`Const` / `Static` / top-level `Let`:** Check `l.value` against expected type `sym_types[id]`.
   - **`Function`:** Bind parameter types into `sym_types` (with `sym_mut[id] = false`), then check the function body with `current_ret = Some(sig.ret)` and `loop_depth = 0`.
   - **Nested `fn` inside a `Block`:** Mirroring `Resolver`'s block pre-pass, entering a `Block` first registers the `FnSig` of every `StmtKind::Item(ItemKind::Function)` in `block.stmts` into `fn_sigs`, then checks statements in source order. Checking a nested `fn` saves and restores `current_ret` and `loop_depth` (reset to `0`, so `break`/`continue` inside a nested function cannot target an outer loop).

## Checking rules

### Lowering AST `Type` to `Ty`

| AST `TypeKind` | Resolved `Ty` | Checks |
| :--- | :--- | :--- |
| `TypeKind::Int32` | `Ty::Int` | None |
| `TypeKind::Bool` | `Ty::Bool` | None |
| `TypeKind::Str` | `Ty::Str` | None |
| `TypeKind::Void` | `Ty::Void` | None |
| `TypeKind::Array(elem, raw_size)` | `Ty::Array(Box::new(ty), n)` | Lower `elem` and parse `raw_size` as `u64`. Error on size `0` or out-of-range size, returning `Ty::Err`. |

### Statements

| AST `StmtKind` | Rule |
| :--- | :--- |
| `StmtKind::Declaration(l)` | Lower `l.tpe` to `declared`. Check `l.value` against `declared`. Store `sym_types[id] = declared` and `sym_mut[id] = matches!(l.mutability, Mut::Mut)`. |
| `StmtKind::Assign(targets, values)` | Require `targets.len() == values.len()`. Verify each target is an assignable **place** (`ExprKind::Ident` or `ExprKind::Index`) whose root binding is mutable. Check each `values[i]` against `targets[i]`'s type. |
| `StmtKind::While(cond, body)` | Check `cond` has type `Ty::Bool`. Increment `loop_depth`, check `body`, decrement `loop_depth`. |
| `StmtKind::DoWhile(body, cond)` | Increment `loop_depth`, check `body`, decrement `loop_depth`. Check `cond` has type `Ty::Bool`. |
| `StmtKind::Loop(body)` | Increment `loop_depth`, check `body`, decrement `loop_depth`. |
| `StmtKind::For(_var, span, iter, body)` | Check `iter` has type `Ty::Range`. Store `sym_types[id] = Ty::Int` and `sym_mut[id] = false`. Increment `loop_depth`, check `body`, decrement `loop_depth`. |
| `StmtKind::Break` / `StmtKind::Continue` | Error if `loop_depth == 0`. |
| `StmtKind::Semi(e)` | Check `e` with `Expect::Stmt`; its value is discarded. |
| `StmtKind::Expr(e)` | Check `e` with `Expect::Stmt` (non-tail `if` without `else` is valid here). |
| `StmtKind::Item(item)` | Signature already collected in block pre-pass; check nested function body. |
| `StmtKind::Empty` | No-op. |

#### Assignable places and mutability

A target expression in `StmtKind::Assign` is valid only when it has one of these shapes:

- **`ExprKind::Ident(name)`:** Must resolve to `Res::Symbol(id)` whose `SymbolKind` is `Local`, `Param`, `Static`, or `TopLevelLet` with `sym_mut[id] == true`. Assigning to a function, `const`, immutable binding, parameter, `for` variable, or `Builtin` is an error.
- **`ExprKind::Index(arr, idx)`:** `arr` must itself be a mutable place; `idx` must have type `Ty::Int`.
- **Any other expression** (such as `f() = 1` or `1 = 2`): error (`"invalid assignment target"`).

### Expressions

`check_expr(&mut self, expr: &Expr, expect: Expect<'_>) -> Ty` returns the expression's type. `expect` (`Stmt`, `AnyValue`, or `Type(&Ty)`) distinguishes statement position from value position (for `if` without `else` and array literals).

| AST `ExprKind` | Rule and result `Ty` |
| :--- | :--- |
| `ExprKind::Lit(Int(raw))` | Parse as `i32` (error if out of range); result is `Ty::Int`. |
| `ExprKind::Lit(Bool(_))` | `Ty::Bool` |
| `ExprKind::Lit(Str(_))` | `Ty::Str` |
| `ExprKind::Ident(name)` | Read `resolver.results[&expr.span]`: `Res::Symbol(id)` with variable kind -> `sym_types[id]`; `SymbolKind::Fn` -> error (`not a value`); `Res::Builtin(_)` -> error (`must be called`); `Res::Err` -> `Ty::Err`. |
| `ExprKind::Unary(Neg, e)` | Handles `-2147483648` literal directly; otherwise `e` must be `Ty::Int` and result is `Ty::Int`. |
| `ExprKind::Unary(Not, e)` | `e` must be `Ty::Bool`; result is `Ty::Bool`. |
| `ExprKind::Binary(l, op, r)` (`Add Sub Mul Div Rem`) | Both `l` and `r` must be `Ty::Int`; result is `Ty::Int`. |
| `ExprKind::Binary(l, op, r)` (`Lt Le Gt Ge`) | Both `l` and `r` must be `Ty::Int`; result is `Ty::Bool`. |
| `ExprKind::Binary(l, op, r)` (`Eq Ne`) | `l` and `r` must have matching comparable types (`Int`, `Bool`, or `Str`); result is `Ty::Bool`. |
| `ExprKind::Binary(l, op, r)` (`And Or`) | Both `l` and `r` must be `Ty::Bool`; result is `Ty::Bool`. |
| `ExprKind::Range(start, end)` | Both `start` and `end` must be `Ty::Int`; result is `Ty::Range`. |
| `ExprKind::Return(opt)` | Must be inside a function (`current_ret` is `Some(ret)`). If `None`, require `ret == Ty::Void`. If `Some(e)`, check `e` against `ret`. Expression type is `Ty::Never`. |
| `ExprKind::Block(block)` | Pre-pass nested `fn` signatures, check all `block.stmts`, then return tail type (or `Ty::Never` if a statement diverges, else `Ty::Void`). |
| `ExprKind::If(cond, then_b, Some(else_b))` | `cond` must be `Ty::Bool`. Check `then_b` and `else_b` with `expect` and unify both branch types. |
| `ExprKind::If(cond, then_b, None)` | `cond` must be `Ty::Bool`. Under `Expect::Stmt`, check `then_b` and return `Ty::Void`. In value position, `then_b` must match `Ty::Bool`, and the result is `Ty::Bool`. |
| `ExprKind::Call(callee, args)` | Two call forms (see below): built-in `print` and direct function call `f(args)`. |
| `ExprKind::Index(arr, idx)` | `arr` must have type `Ty::Array(elem, _)`, `idx` must have type `Ty::Int`; result is `*elem`. |
| `ExprKind::Array(elems)` | Check all elements have matching type `T` (seeded from `Expect::Type(Ty::Array(exp, _))` when present). Result is `Ty::Array(Box::new(T), elems.len() as u64)`. |

#### Call forms (`ExprKind::Call(callee, args)`)

1. **Built-in `print`:** When `callee` is `ExprKind::Ident(_)` and `resolver.results[&callee.span]` is `Res::Builtin(Builtin::Print)`:
   - Require `args.len() == 1`.
   - Check `args[0]`; its type must be `Ty::Int`, `Ty::Bool`, or `Ty::Str` (or `Ty::Err`).
   - Result is `Ty::Void`.
2. **Direct function call (`f(args)`):** When `callee` is `ExprKind::Ident(name)` and `resolver.results[&callee.span]` is `Res::Symbol(id)` with `resolver.symbols[id].kind == SymbolKind::Fn`:
   - Look up `sig = &fn_sigs[&id]`.
   - Check `args.len() == sig.params.len()` and each `args[i]` matches `sig.params[i]`.
   - Result is `sig.ret`.
3. **Otherwise:** If `callee` resolved to `Res::Err`, check arguments to find inner errors and return `Ty::Err`. Otherwise report a "not a function" or "not callable" error and return `Ty::Err`.

### Function body return check

For a `Function` with expected return type `ret`:
- Check `func.body` with `Expect::Stmt` when `ret == Ty::Void`, or `Expect::Type(&ret)` otherwise.
- If `ret != Ty::Void`, verify the body's resulting type matches `ret` (either via its tail expression or via diverging `Ty::Never` from `return` on all paths).

## Error recovery and `Ty::Err`

Type compatibility uses a single helper `types_match(a: &Ty, b: &Ty) -> bool`:

- Returns `true` if `a == b`.
- Returns `true` if either side is `Ty::Err` (prevents cascading errors from an earlier failure).
- Returns `true` if either side is `Ty::Never` (diverging expressions unify with any expected type).
- For `Ty::Array(a_elem, a_len)` and `Ty::Array(b_elem, b_len)`, returns `a_len == b_len && types_match(a_elem, b_elem)`.
- Otherwise returns `false`.

When an error is detected, `TypeChecker` pushes a `TypeError` onto `errors`, returns `Ty::Err`, and keeps checking subsequent statements and items so one run reports all independent type errors.

## Test cases

Unit tests in `src/tests/typeck.rs` cover these cases:

- **Initialization:** `let x: int = 1;` passes; `let x: int = true;` fails with a type mismatch.
- **Assignments:** `let mut x: int = 1; x = 2;` passes; assigning to immutable `let`, assigning the wrong type, count mismatch (`a, b = 1;`), and non-place target (`f() = 1;`) all fail.
- **Operators and loops:** `1 + 2 * 3`, `do ... while`, and `-2147483648` pass; `1 + true`, `!1`, `true < false`, `if 1 {}`, `while 0 {}`, `for i in 1 {}`, `let x: int = if c { 1 };`, and `break`/`continue` outside a loop fail.
- **Calls, arrays, and entry point:** argument count/type mismatches, `print` arity/void argument, `[int, 0]`, integer overflow (`2147483648`), and `check_main` validation (missing `main`, parameters on `main`, non-void `main`).
- **Multi-error collection and poisoning:** two independent type errors in one function report two errors; using an unresolved `Res::Err` variable does not produce extra cascading type errors.

## Design reasons

- **Separate pass from name resolution:** Name resolution builds `Resolver.results` without needing types, and type checking reads `Resolver.results` without maintaining a lexical scope stack.
- **Lower AST `Type` to `Ty`:** Structural `PartialEq` on `Ty` gives type checking, TAC generation, and backend codegen one uniform type representation.
- **`Ty::Err` poison type:** Matches `Res::Err` in [symbol-table.md](symbol-table.md#outputs) so one bad declaration reports one error instead of flooding later expressions with false mismatches.
- **Outputs keyed by `SymbolId`:** Reusing the unified `SymbolId` from `src/symbol/` avoids modifying AST nodes and gives TAC generation and JSON log writers `O(1)` access to every symbol's type and mutability.

Since: 2026-12-04
