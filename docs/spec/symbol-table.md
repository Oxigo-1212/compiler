# Symbol table

Purpose: defines what the symbol table of the UPL compiler is, how symbols are identified, and how lexical scopes resolve names.

Reader: developers of the UPL compiler frontend.

Updated: 2026-12-07.

This page has no `@doc:` tag of its own. Name resolution is implemented in `src/symbol/` (`mod.rs`, `symbol.rs`, `resolve.rs`) and called from `src/main.rs` after parsing. It reads the Abstract Syntax Tree (AST) described in [items.md](items.md), [statements.md](statements.md), and [operations.md](operations.md).

Sections:

- [Definition](#definition)
- [Scopes inside a function body](#scopes-inside-a-function-body)

## Definition

### Intuition

Every name in a program appears in one of two roles:

| Role | What it does | Examples |
| :--- | :--- | :--- |
| **Declaration** | Introduces a name and its kind in a scope. | `let h`, parameter `w: int`, `for i`, `fn area`, `const MAX`, `static COUNT` |
| **Use** | Refers to a name declared elsewhere or built in. | `h` in `w * h`, `area(2)`, `print(x)` |

The **symbol table** records every declared symbol once in an append-only table and links each use to its target. Later phases (`TypeChecker`, `TacGen`, and log exporters) read those links instead of repeating lexical lookup.

### Identity of a declaration

Every declaration—whether a top-level item, nested function, parameter, local `let`, or `for` loop variable—receives one unified `SymbolId` (`usize`), which is its index in `Resolver::symbols`.

- **Declaration lookup:** Each declaration node carries a parser-generated `lrpar::Span`. `Resolver::symbol_by_span` maps that `Span` to its `SymbolId` in `O(1)` time.
- **Use lookup:** Each identifier use (`ExprKind::Ident`) carries its own `Span`. `Resolver::results` maps that `Span` to `Res::Symbol(SymbolId)`, `Res::Builtin(Builtin)`, or `Res::Err`.

### Outputs

`Resolver` builds read-only tables during name resolution and exposes them to later phases:

```rust
pub type SymbolId = usize;

pub enum SymbolKind {
    Fn,
    Const,
    Static,
    TopLevelLet,
    Param,
    Local,
}

pub struct Symbol {
    pub id: SymbolId,      // index in `Resolver::symbols`
    pub name: String,      // source identifier
    pub kind: SymbolKind,  // declaration category
    pub scope: String,     // "S0" for module scope; "S1", "S2", ... for nested scopes
    pub span: Span,        // declaration source span
}

pub enum Builtin {
    Print,
}

pub enum Res {
    Symbol(SymbolId),  // any declared function, global, parameter, or local
    Builtin(Builtin),  // compiler-provided function (`print`) when not shadowed
    Err,               // unresolved name; also recorded in `errors`
}

pub enum ResolveError {
    UnresolvedName { name: String, span: Span },
    DuplicateDefinition { name: String, span: Span },
    DuplicateParameter { name: String, span: Span },
}

// Public output fields on `Resolver`:
pub symbols: Vec<Symbol>                    // append-only table of all declarations in source order
pub symbol_by_span: HashMap<Span, SymbolId> // declaration Span -> SymbolId
pub results: HashMap<Span, Res>             // use-site Span -> resolution target
pub errors: Vec<ResolveError>               // all resolution errors collected during the walk
```

- **Symbol arena (`symbols`):** Appends each declaration once in source order with its `id`, `name`, `kind`, `scope`, and `span`. Because entries are never popped, the table remains available after lexical scopes close and when semantic analysis fails.
- **Declaration lookup (`symbol_by_span`):** Maps any declaration `Span` (top-level item, nested function, parameter, local `let`, or `for` loop variable) to its `SymbolId` in `O(1)` time.
- **Use lookup (`results`):** Maps each `ExprKind::Ident` use `Span` to `Res`. `TypeChecker` and `TacGen` inspect `resolver.symbols[id].kind` to distinguish functions, globals, parameters, and locals.
- **Built-in fallback (`Builtin`):** `Res::Builtin(Builtin::Print)` resolves `print` when no local or item defines `print`. Built-ins stay outside `symbols` because they have no source declaration span, scope, or fixed monomorphic signature.
- **Accumulate-and-continue errors (`errors`):** When lookup fails, `resolve_name` records `Res::Err` in `results` and pushes `ResolveError::UnresolvedName` onto `errors`, then keeps walking so one run reports every unresolved name. `CompileError::from_resolve` in `src/error.rs` converts each entry into `CompileError::Resolve` (see [Errors](errors.md#error-report)).

### What it does not do

| Not its job | Done by | Reason |
| :--- | :--- | :--- |
| Types, such as "`x` is an `int`" | Type checking (`src/typeck/`) | Type checking needs resolved `SymbolId` links first. |
| Values and memory layout | Code generation (`src/tac/`, `src/llvm/`) | The symbol table runs at compile time only. |

### Design reasons

- **Unified `SymbolId` for all declarations:** Every item and local shares one index type, so `TypeChecker` and `TacGen` key their tables by `SymbolId` instead of maintaining separate `DefId` and `Span` maps.
- **Permanent arena separate from the scope stack:** The scope stack discards frames when leaving blocks, while `symbols` retains every declaration's name, scope ID, and span for downstream passes and structured logs.
- **Links stored beside the AST:** The AST stores only source syntax. Resolution links live in `Resolver` maps keyed by AST spans.

Since: 2026-11-24

## Scopes inside a function body

### Scope stack and module table

While walking a function body, `Resolver` stores active lexical scopes in a last-in, first-out (LIFO) stack (`scopes: Vec<Scope>`). Entering a function parameter list, a `Block`, or a `for` loop pushes a `Scope` with a monotonic identifier (`"S1"`, `"S2"`, ...); leaving it pops that `Scope`.

```rust
pub(super) struct Scope {
    pub(super) id: String,                     // "S1", "S2", ...
    pub(super) locals: HashMap<String, SymbolId>,
    pub(super) items: HashMap<String, SymbolId>,
    pub(super) is_fn_boundary: bool,           // true on a function's parameter scope
}
```

Module-level declarations (`fn`, `const`, `static`, top-level `let`) live in `global_items: HashMap<String, SymbolId>` under scope `"S0"`. `collect_items` populates `global_items` before body resolution starts, never pops it, and searches it after `scopes`.

### Nested items in a block

Entering a `Block` runs a pre-pass over `block.stmts` before walking any statement or nested function body:

1. **Push a scope:** Call `push_scope(false)` to push an empty `Scope` with a fresh `"S<n>"` ID.
2. **Pre-pass `StmtKind::Item`:** Register every nested `Function` in `block.stmts` into `symbols` and `Scope.items` (recording `DuplicateDefinition` on duplicates). Do not walk function bodies during this loop.
3. **Walk statements in order:** Resolve each statement, declaring `StmtKind::Declaration` names into `Scope.locals` after resolving their initializers, and walking nested function bodies.
4. **Resolve the tail and pop:** Resolve `block.tail` if present, then pop the `Scope`.

### Function boundary

Name lookup walks `scopes` from top to bottom, then checks `global_items`:

- **Before a function boundary:** Lookup checks `Scope.locals` first, then `Scope.items`.
- **Past a function boundary:** Once lookup crosses a `Scope` with `is_fn_boundary == true`, it skips `Scope.locals` in all outer scopes and checks only `Scope.items` and `global_items`. Nested functions can call outer functions and read globals, but cannot capture outer locals.

### Lookup algorithm

`resolve_name(&mut self, name: &str, use_span: Span)` resolves an identifier and writes to `results` in this order:

1. **Initialize boundary flag:** Set `crossed_fn_boundary = false`.
2. **Walk `scopes` from top to bottom:** For each `scope` in `self.scopes.iter().rev()`:
   - If `!crossed_fn_boundary`, check `scope.locals.get(name)`. If found, insert `Res::Symbol(id)` at `results[use_span]` and return.
   - Check `scope.items.get(name)`. If found, insert `Res::Symbol(id)` at `results[use_span]` and return.
   - If `scope.is_fn_boundary`, set `crossed_fn_boundary = true`.
3. **Check the module item table:** Check `self.global_items.get(name)`. If found, insert `Res::Symbol(id)` at `results[use_span]` and return.
4. **Check built-ins:** If `name == "print"`, insert `Res::Builtin(Builtin::Print)` at `results[use_span]` and return. Checking built-ins last lets user declarations shadow `print`.
5. **Record unresolved:** Insert `Res::Err` at `results[use_span]` and push `ResolveError::UnresolvedName { name, span: use_span }` onto `self.errors`.

### AST walk rules

Each AST node in `src/ast.rs` is walked in this order:

| AST node | Scope push / pop | Declarations | Lookups and child order |
| :--- | :--- | :--- | :--- |
| `Function` | `push_scope(true)`; pop after `body` | Allocate `SymbolKind::Param` for each parameter into `locals` (error on duplicate parameter). | Walk `body` (`Block`). |
| `Block` | `push_scope(false)`; pop after `tail` | Pre-pass `stmts`: allocate `SymbolKind::Fn` for each nested `Function` into `items` (error on duplicate). | Walk `stmts` in order, then walk `tail` if `Some`. |
| `StmtKind::Declaration(Let)` | None | After resolving `value`, check top `Scope.locals`: record `DuplicateDefinition` if present, else allocate `SymbolKind::Local` into `locals`. | Resolve `let.value` (`Expr`), then declare `let.name`. |
| `StmtKind::For(var, span, iter, body)` | `push_scope(false)` before `body`; pop after `body` | Allocate `SymbolKind::Local` for `var` into the new `Scope.locals`. | Resolve `iter` (`Expr`) in the outer scope first, then push scope, declare `var`, and walk `body`. |
| `StmtKind::Item(ItemKind::Function(func))` | Handled by `Function` | Already registered in `Block` pre-pass. | Walk `func` (`Function`). |
| `ExprKind::Ident(name)` | None | None | Call `resolve_name(name, expr.span)`. |
| `ExprKind::If`, `StmtKind::While`, `StmtKind::DoWhile`, `StmtKind::Loop`, other `Expr`/`Stmt` | None (nested `Block` nodes push their own scopes) | None | Walk child expressions and statements in source order. |

### Test cases

Unit tests in `src/tests/typeck.rs` run `Resolver::resolve` and `TypeChecker::check` together and cover these cases:

- **Parameter and shadowing:** In `fn f(x: int) -> int { let x: int = x + one(); { let x: int = 2; print(x); } x }`, the initializer `x` resolves to the parameter, the inner block shadows `x`, and the tail `x` resolves to the outer `let`.
- **Duplicate local in same block:** Two `let x` declarations in the same block record `ResolveError::DuplicateDefinition`.
- **Duplicate parameters:** `fn bad(a: int, a: int)` records `ResolveError::DuplicateParameter`.
- **Nested `fn` and function boundary:** A nested `fn` resolves calls to itself and sibling nested functions, while referencing an outer local records `Res::Err`.
- **Error collection:** Unresolved names record `Res::Err` in `results` and append to `errors` without stopping the walk.

### Design reasons

- **Block pre-pass for nested functions:** Pre-registering nested `fn` items lets a nested function call itself and sibling nested functions declared later in the same block.
- **Separate `locals` and `items` maps per `Scope`:** Crossing a function boundary must hide outer locals while keeping outer functions visible. Keeping two maps enforces that rule in one branch without scanning `SymbolKind`.
- **Separate `ResolveError` from `CompileError`:** Keeping `ResolveError` with raw `lrpar::Span` values keeps `src/symbol/` independent of `lrlex`, while `src/error.rs` remains the only module that calls `lexer.line_col(span)`.

Since: 2026-11-25
