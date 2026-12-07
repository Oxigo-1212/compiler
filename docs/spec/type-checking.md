# Type checking

Purpose: defines the type system of UPL, the type-checking rules applied after name resolution, and the type tables passed to intermediate code generation (TAC).

Reader: developers of the UPL compiler frontend.

Updated: 2026-12-07.

This page has no `@doc:` tag of its own. Type checking is implemented in `src/typeck.rs` and runs after name resolution. It reads the AST ([items.md](items.md), [statements.md](statements.md), [expressions.md](expressions.md), [operations.md](operations.md), [types.md](types.md)) together with the links produced by `Resolver` ([symbol-table.md](symbol-table.md)).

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

Type checking does not perform lexical scope lookup again. Whenever it encounters a name (`Expr::Path`, `Expr::SelfValue`, `Type::Name`), it reads the link already recorded in `Resolver.results`.

### Responsibilities

| Checked by type checking | Examples |
|:---|:---|
| Variable and item initializers | `let x: int = true;` (error: expected `int`, found `bool`) |
| Assignments | Count match (`a, b = 1`), assignable place (`f() = 1`), mutability (`x = 2` on immutable `let`), target/value type match |
| Unary and binary operators | `1 + true`, `!3`, `true < false` |
| Branch and loop conditions | `if 1 { }`, `while "hi" { }`, `for i in true { }` |
| `if` without `else` as a value | `let x: int = if c { 1 };` (error: must be `bool` or have `else`) |
| Function calls, arguments, and `return` | Wrong argument count or type, returning `bool` from `-> int` |
| Loop control flow | `break;` or `continue;` outside any loop |
| Built-in `print` | Argument count and printable type (`int`, `bool`, `str`) |
| Structs, fields, literals, and `impl` methods | `p.x`, `.{ x: 1 }` expected-type check, `p.get()`, `impl Q` without `struct Q` |
| Arrays | Size-0 array type `[int, 0]`, homogeneous element types, `int` index in `a[i]` |

### What it does not do

| Not its job | Done by | Reason |
|:---|:---|:---|
| Lexical scope lookup and shadowing | Name resolution (`src/symbol.rs`) | Already resolved into `Resolver.results` and `Resolver.defs`. |
| Multi-file visibility (`pub`, `use`, `export`) | Module resolution (Half 2) | Handled when multi-file loading is added. |
| Temporaries, labels, and control-flow jumps | TAC generation | Operates on a type-checked AST and type tables. |

## Internal type representation

AST `Type` nodes ([types.md](types.md#type)) still carry raw source paths (`Type::Name(Path)`). Type checking lowers each AST `Type` into a resolved internal type `Ty` where every struct refers directly to its `DefId`:

```rust
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Ty {
    Int,                    // `int` (32-bit signed integer)
    Bool,                   // `bool`
    Str,                    // `str`
    Void,                   // absence of a value (statements, loops, `fn` without `-> Type`)
    Never,                  // diverging expression (`return`); compatible with any expected type
    Range,                  // `a .. b` where both bounds are `Int`; valid as `for` iterable
    Struct(DefId),          // resolved struct type, linked through `Resolver.results`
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
    pub self_struct: Option<DefId>, // `Some(struct_id)` for `self` methods, `None` otherwise
    pub params: Vec<Ty>,
    pub ret: Ty,                    // `Ty::Void` when `Function.return_type` is `None`
}

#[derive(Debug, Clone)]
pub struct StructInfo {
    pub name: String,
    pub fields: HashMap<String, Ty>,
    pub methods: HashMap<String, FnSig>,
}
```

## Outputs

`TypeChecker` borrows the resolved name table from `Resolver` (`&Resolver`) and produces typed side tables keyed by the same identities (`Span` for locals, `DefId` for items) so TAC generation can read them without re-checking the AST:

```rust
pub struct TypeChecker<'a> {
    resolver: &'a Resolver,

    // Permanent outputs for TAC and code generation:
    pub local_types: HashMap<Span, Ty>,       // local decl Span -> Ty
    pub local_mut: HashMap<Span, bool>,       // local decl Span -> true if `mut`
    pub item_types: HashMap<DefId, Ty>,       // const / static / top-level let -> Ty
    pub item_mut: HashMap<DefId, bool>,       // const / static / top-level let -> true if `mut`
    pub fn_sigs: HashMap<DefId, FnSig>,       // top-level and nested fn -> signature
    pub structs: HashMap<DefId, StructInfo>,  // struct DefId -> name + fields + impl methods
    pub errors: Vec<TypeError>,               // converted to CompileError::Type in src/error.rs

    // Walk context (active only while checking items and functions):
    struct_by_name: HashMap<String, DefId>,   // struct name -> DefId for `impl` lookup
    accepted_methods: HashSet<Span>,          // non-duplicate `impl` method spans
    current_ret: Option<Ty>,                  // expected return type of the enclosing fn
    loop_depth: usize,                        // nesting depth of `while` / `do ... while` / `loop` / `for`
}
```

- **Declaration lookup:** Because `Resolver` populates `def_by_span: HashMap<Span, DefId>` for every top-level and nested item, `TypeChecker` looks up any item's `DefId` directly from its declaration `Span`.
- **Node-level error spans:** `Type`, `Expr`, `Stmt`, `Block`, `Field`, and `Impl` each store their own `span: Span` property in `src/ast.rs`. Diagnostics report errors directly at the offending node (`ty.span`, `stmt.span`, `expr.span`, `f.node.span`, `imp.span`) without a fallback `current_span` register.

## Two-pass checking order

Because items in a module may refer to each other in any order (for example, `fn main()` calling `fn add()` defined below it, or `impl P` appearing before `struct P`), `TypeChecker::check(&mut self, items: &[ItemKind])` runs in two passes:

1. **Pass 1 — Collect declarations and signatures (`collect_items`):**
   - **Structs (`ItemKind::Struct`):** Look up `def_id = resolver.def_by_span[&s.span]`. Insert an empty `StructInfo` first so recursive/mutual references exist, then lower each field's `Type` to `Ty` (recording an error on duplicate field names in the same struct).
   - **Functions (`ItemKind::Function`):** Lower parameter types and optional return type (`None` becomes `Ty::Void`) into `fn_sigs[def_id]`.
   - **Module variables (`ItemKind::Const`, `Static`, `Let`):** Lower `l.tpe` into `item_types[def_id]` and record `l.mutability` in `item_mut[def_id]` (`Const` is always `Mut::Not`).
   - **Impl blocks (`ItemKind::Impl`):** Find the target struct `DefId` by `imp.id` (error if no struct with that name exists). For each method, lower its signature (`self_struct: Some(struct_id)` when `SelfParam::Value`, `None` when `SelfParam::Not`) and insert into `structs[struct_id].methods` (error on duplicate method name).
2. **Pass 2 — Check bodies and initializers (`check_item`):**
   - **`Const` / `Static` / top-level `Let`:** Check `l.value` against expected type `item_types[def_id]`.
   - **`Function`:** Check the function body with `current_ret = Some(sig.ret)`, `current_self = None`, `loop_depth = 0`.
   - **`Impl`:** For each method, check its body with `current_ret = Some(sig.ret)`, `current_self = sig.self_struct`, `loop_depth = 0`.
   - **Nested `fn` inside a `Block`:** Mirroring `Resolver`'s block pre-pass, entering a `Block` first registers the `FnSig` of every `Stmt::Item(ItemKind::Function)` in `block.stmts` into `fn_sigs`, then checks statements in source order. Checking a nested `fn` saves and restores `current_ret`, `current_self` (reset to `None`), and `loop_depth` (reset to `0`, so `break`/`continue` inside a nested function cannot target an outer loop).

## Checking rules

### Lowering AST `Type` to `Ty`

| AST `Type` | Resolved `Ty` | Checks |
|:---|:---|:---|
| `Type::Int32` | `Ty::Int` | None |
| `Type::Bool` | `Ty::Bool` | None |
| `Type::Str` | `Ty::Str` | None |
| `Type::Void` | `Ty::Void` | None |
| `Type::Name(path)` | `Ty::Struct(def_id)` | Read `resolver.results[&path.pos]`. Must be `Res::Item(id)` whose `defs[id].def_kind == DefKind::Struct`; otherwise error and return `Ty::Err`. |
| `Type::Array(elem, size)` | `Ty::Array(Box::new(ty), size)` | Lower `elem`. If `size == 0`, record a zero-size array error and return `Ty::Err`. |

### Statements

| AST `Stmt` | Rule |
|:---|:---|
| `Stmt::Declaration(l)` | Lower `l.tpe` to `declared_ty`. Check `l.value` with expected type `Some(&declared_ty)`; error if `val_ty` does not match `declared_ty`. Store `local_types[l.span] = declared_ty` and `local_mut[l.span] = l.mutability`. |
| `Stmt::Assign(targets, values)` | 1. Require `targets.len() == values.len()`. 2. For each target, verify it is an assignable **place** (`Expr::Path`, `Expr::Field`, or `Expr::Index`) and that its root binding is mutable (`Mut::Mut`). 3. Check each `values[i]` against `targets[i]`'s type. |
| `Stmt::While(cond, body)` | Check `cond` has type `Ty::Bool`. Increment `loop_depth`, check `body`, decrement `loop_depth`. |
| `Stmt::DoWhile(body, cond)` | Increment `loop_depth`, check `body`, decrement `loop_depth`. Check `cond` has type `Ty::Bool`. |
| `Stmt::Loop(body)` | Increment `loop_depth`, check `body`, decrement `loop_depth`. |
| `Stmt::For(var, span, iter, body)` | Check `iter` has type `Ty::Range`. Store `local_types[span] = Ty::Int` and `local_mut[span] = Mut::Not`. Increment `loop_depth`, check `body`, decrement `loop_depth`. |
| `Stmt::Break` / `Stmt::Continue` | Error if `loop_depth == 0`. |
| `Stmt::Semi(e)` | Check `e` with no expected type (`None`); its value is discarded. |
| `Stmt::Expr(e)` | Check `e` with no expected type (`None`) as a statement (non-tail `if` without `else` is always valid here). |
| `Stmt::Item(item)` | Signature already collected in block pre-pass; check nested function body. |
| `Stmt::Empty` | No-op. |

#### Assignable places and mutability

A target expression in `Stmt::Assign` is valid only when it has one of these shapes:

- **`Expr::Path(p)`:** Must resolve to `Res::Local(span)` with `local_mut[span] == Mut::Mut`, or `Res::Item(id)` with `defs[id].def_kind` in `{Static, TopLevelLet}` and `item_mut[id] == Mut::Mut`. Assigning to a function, `const`, immutable `let`, parameter, `for` variable, or `Builtin` is an error.
- **`Expr::Field(base, field)`:** `base` must itself be a mutable place (or `Expr::SelfValue` inside a method, where `self.x = v;` is allowed per [Self parameter](items.md#self-parameter)).
- **`Expr::Index(arr, idx)`:** `arr` must itself be a mutable place; `idx` must have type `Ty::Int`.
- **Any other expression** (such as `f() = 1` or `1 = 2`): error ("invalid assignment target").

### Expressions

`check_expr(&mut self, expr: &Expr, expected: Option<&Ty>) -> Ty` returns the expression's type. `expected` flows downward only where context typing is needed (struct literals `.{ ... }` and `if` without `else`).

| AST `Expr` | Rule and result `Ty` |
|:---|:---|
| `Expr::Lit(Int(_))` | `Ty::Int` |
| `Expr::Lit(Bool(_))` | `Ty::Bool` |
| `Expr::Lit(Str(_))` | `Ty::Str` |
| `Expr::Path(path)` | Read `resolver.results[&path.pos]`: `Res::Local(s)` -> `local_types[s]`; `Res::Item(id)` -> `item_types[id]` (error if it names a `Struct` or bare `Fn` used as a value outside a call); `Res::Builtin(_)` -> only valid as callee of `Expr::Call`; `Res::Err` -> `Ty::Err`. |
| `Expr::SelfValue(span)` | Read `resolver.results[&span]`. If `Res::Local(s)`, return `local_types[s]` (`Ty::Struct(current_self)`). If `Res::Err`, return `Ty::Err`. |
| `Expr::Unary(Neg, e)` | `e` must be `Ty::Int`; result is `Ty::Int`. |
| `Expr::Unary(Not, e)` | `e` must be `Ty::Bool`; result is `Ty::Bool`. |
| `Expr::Binary(l, op, r)` (`Add Sub Mul Div Rem`) | Both `l` and `r` must be `Ty::Int`; result is `Ty::Int`. |
| `Expr::Binary(l, op, r)` (`Lt Le Gt Ge`) | Both `l` and `r` must be `Ty::Int`; result is `Ty::Bool`. |
| `Expr::Binary(l, op, r)` (`Eq Ne`) | `l` and `r` must have the same comparable type (`Int`, `Bool`, or `Str`); result is `Ty::Bool`. |
| `Expr::Binary(l, op, r)` (`And Or`) | Both `l` and `r` must be `Ty::Bool`; result is `Ty::Bool`. |
| `Expr::Range(start, end)` | Both `start` and `end` must be `Ty::Int`; result is `Ty::Range`. |
| `Expr::Return(opt)` | Must be inside a function (`current_ret` is `Some(ret)`). If `None`, require `ret == Ty::Void`. If `Some(e)`, check `e` against `Some(&ret)` and require match. Expression type is `Ty::Never`. |
| `Expr::Block(block)` | Pre-pass nested `fn` signatures, check all `block.stmts`, then if `block.tail` is `Some(t)` return `check_expr(t, expected)`, else return `Ty::Void`. |
| `Expr::If(cond, then_b, Some(else_b))` | `cond` must be `Ty::Bool`. Check `then_b` and `else_b` with `expected`. Unify both branch types (if one is `Never`, result is the other; if both match, result is that type; otherwise error and return `Ty::Err`). |
| `Expr::If(cond, then_b, None)` | `cond` must be `Ty::Bool`. If used as a statement (`expected` is `None` and result is discarded by `Stmt::Expr`), check `then_b` and return `Ty::Void`. If used as a value (`expected` is `Some(_)` or in a value position such as an operand or tail), `then_b` must have type `Ty::Bool` (or `Ty::Never`), and the result is `Ty::Bool`; otherwise error. |
| `Expr::Call(callee, args)` | Three call forms (see below): built-in `print`, method call `obj.m(args)`, and function call `f(args)`. |
| `Expr::Field(base, name)` | Check `base` has type `Ty::Struct(id)`. Look up `name` in `structs[id].fields`; return its `Ty`, or error if missing. |
| `Expr::Index(arr, idx)` | `arr` must have type `Ty::Array(elem, _)`, `idx` must have type `Ty::Int`; result is `*elem`. |
| `Expr::Array(elems)` | Check all elements have the same type `T` (if `expected` is `Some(Ty::Array(elem_ty, _))`, pass `Some(elem_ty)` into each element). Result is `Ty::Array(Box::new(T), elems.len() as u64)`. |
| `Expr::FieldInits(inits)` | Requires `expected` to be `Some(Ty::Struct(id))` (error if no expected struct type is known). Verify every `init.name` exists in `structs[id].fields`, no field is initialized twice, no required field is omitted, and each `init.value` matches its field's type. Result is `Ty::Struct(id)`. |

#### Call forms (`Expr::Call(callee, args)`)

1. **Built-in `print`:** When `callee` is `Expr::Path(p)` and `resolver.results[&p.pos]` is `Res::Builtin(Builtin::Print)`:
   - Require `args.len() == 1`.
   - Check `args[0]`; its type must be `Ty::Int`, `Ty::Bool`, or `Ty::Str` (or `Ty::Err`).
   - Result is `Ty::Void`.
2. **Method call (`obj.m(args)`):** When `callee` is `Expr::Field(base, method_name)`:
   - Check `base` has type `Ty::Struct(struct_id)`.
   - Look up `method_name` in `structs[struct_id].methods` and require `sig.self_struct.is_some()` (static methods are not called on an instance).
   - Check `args.len() == sig.params.len()` and each `args[i]` matches `sig.params[i]`.
   - Result is `sig.ret`.
3. **Direct function call (`f(args)`):** When `callee` is `Expr::Path(p)` and `resolver.results[&p.pos]` is `Res::Item(def_id)` with `defs[def_id].def_kind == DefKind::Fn`:
   - Look up `sig = &fn_sigs[&def_id]`.
   - Check `args.len() == sig.params.len()` and each `args[i]` matches `sig.params[i]`.
   - Result is `sig.ret`.
4. **Otherwise:** If `callee` resolved to `Res::Err`, check arguments to find inner errors and return `Ty::Err`. Otherwise report a "not callable" error and return `Ty::Err`.

### Function body return check

For a `Function` with expected return type `ret`:
- Check `func.body` with `expected = if ret == Ty::Void { None } else { Some(&ret) }`.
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

Tests for type checking must cover at least these cases:

- **Initialization:** `let x: int = 1;` passes; `let x: int = true;` fails with type mismatch.
- **Assignments:** `let mut x: int = 1; x = 2;` passes; assigning to immutable `let`, assigning wrong type, count mismatch (`a, b = 1;`), and non-place target (`f() = 1;`) all fail.
- **Swap assignment:** `let mut a: int = 1; let mut b: int = 2; a, b = b, a;` passes.
- **Operators:** `1 + 2 * 3`, `1 < 2 && true`, `!false`, `1 == 2` pass; `1 + true`, `!1`, `true < false`, `1 == true` fail.
- **Branches and loops:** `if true { 1 } else { 2 }`, `while x < 10 { break; }`, `for i in 0..n { print(i); }` pass; `if 1 {}`, `while 0 {}`, `for i in 1 {}`, `if c { 1 } else { true }`, `let x: int = if c { 1 };`, and `break;` outside a loop all fail.
- **Functions and `return`:** argument count mismatch, argument type mismatch, wrong return type, and missing return value on `-> int` all fail; `return` in `else` branch unifies via `Ty::Never`.
- **Built-in `print`:** `print(1);`, `print(true);`, `print("hi");` pass; `print();`, `print(1, 2);`, and `print(void_fn());` fail.
- **Structs, methods, and arrays:** `.{ x: 1 }` checks fields against expected struct type; `p.x` and `p.get()` resolve through `structs[id]`; `[int, 0]` and `a[true]` fail.
- **Multi-error collection and poisoning:** two independent type errors in one function report two errors; using an already-broken `Res::Err` variable does not produce extra cascading type errors.

## Design reasons

- **Separate pass from name resolution.** Name resolution builds `Resolver.results` without needing types, and type checking reads `Resolver.results` without maintaining a lexical scope stack. Each pass has one job and stays easy to test in isolation.
- **Lower AST `Type` to `Ty`.** Comparing `Type::Name(Path)` by string would conflate unresolved paths and complicate later phases; `Ty::Struct(DefId)` makes type equality structural (`PartialEq`) and directly usable by TAC and code generation.
- **`Ty::Err` poison type.** Matches `Res::Err` in [symbol-table.md](symbol-table.md#outputs): one bad variable declaration should report one error, not flood the user with false type mismatches on every line that references that variable.
- **Outputs keyed by `Span` and `DefId`.** Reusing the same declaration identities as `symbol.rs` avoids modifying AST nodes and gives TAC generation O(1) access to every variable's type and mutability.

Since: 2026-12-04
