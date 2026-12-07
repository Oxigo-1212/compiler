# Errors

Purpose: defines how the UPL compiler represents, classifies, converts, and reports compilation errors across all phases.

Reader: developers of the UPL compiler.

Updated: 2026-12-07.

## error-report

Source: `@doc: error-report` in `src/error.rs`

Used by: `main` in `src/main.rs`, for lexer and parser errors from `parser_y::parse`, Abstract Syntax Tree (AST) action errors from `ActionError`, name-resolution errors from `Resolver::resolve`, and type-checking errors from `TypeChecker::check`.

### Definition

Each compile error is converted to a `CompileError`, classified with an `ErrorCode`, and printed to `stderr` in rustc style. When any error is reported in a phase, the compiler exits with code 1.

```
error: unexpected '}'
 --> parse.upl:1:28
  |
1 | fn main() { let x: int = 2 }
  |                            ^
```

| Variant | `ErrorCode` | JSON code | Trigger |
| :--- | :--- | :--- | :--- |
| `CompileError::Lex` | `ErrorCode::Lex` | `LEX` | No lexer rule matches (`unknown character '$'`). |
| `CompileError::Parse` | `ErrorCode::Syn` | `SYN` | Tokens do not match the grammar (`unexpected <token>` or `unexpected end of file`). |
| `CompileError::AST` | `ErrorCode::Ast` | `AST` | Grammar action fails after parsing succeeds (for example, an invalid escape in `unescape`). |
| `CompileError::Resolve` | `ErrorCode::Sem` | `SEM` | Name-resolution error from `Resolver::resolve` (`unresolved name`, `duplicate definition`, `duplicate parameter`). |
| `CompileError::Type` | `ErrorCode::Sem` | `SEM` | Type-checking or entry-point error from `TypeChecker` (`check`, `check_main`). |
| `CompileError::Tac` | `ErrorCode::Tac` | `TAC` | Three-Address Code (TAC) generation error. |
| `CompileError::Jvm` | `ErrorCode::Jvm` | `JVM` | Java Virtual Machine (JVM) bytecode generation error. |
| `CompileError::Opt` | `ErrorCode::Opt` | `OPT` | Optimization pass error. |
| `CompileError::Other` | `ErrorCode::Other` | `OTH` | Input/Output (I/O) or other compiler error. |

The `-->` line and the `^` marker show where the phase located the error. When `line` or `col` is `None`, `CompileError::report` prints `error: <message>` and ` --> <path>` (or ` --> <path>:<line>`) without source-line highlighting.

### Pipeline order

`main` in `src/main.rs` reports errors phase by phase:

1. **Report `lrpar` errors:** Convert every `LexParseError` in `errs` with `CompileError::from_lrpar`, print each one, and exit with code 1 if `errs` is non-empty.
2. **Report AST-action error:** If `errs` is empty and `result` is `Some(Err(err))`, convert `err` with `ActionError::into_compile_error`, print it if `Some`, and exit with code 1. If `result` is `None`, exit with code 1.
3. **Report semantic errors:** If `result` is `Some(Ok(tree))`, run `Resolver::resolve(&tree)`, `TypeChecker::check(&tree)`, and `TypeChecker::check_main(&tree)`. Convert each `ResolveError` with `CompileError::from_resolve` and each `TypeError` with `CompileError::from_type`, print all of them, and exit with code 1 if either list is non-empty.

### Intention

The rustc layout shows each error beside its source line so readers can locate the fault directly. `ErrorCode` and the accessors `code()`, `line()`, `col()`, and `message()` expose the same error data to structured JavaScript Object Notation (JSON) log writers without duplicating formatting logic.

For syntax errors, the message reports only what `lrpar` found. Because `lrpar` owns parsing and error recovery, any extra guess can mislead:

- **No single "expected" token:** `lrpar` often finds several repairs of equal cost, and picking one misleads (`for i in range 1..3` once printed `expected '%'`).
- **No inferred statement context:** Guessing context such as "in this `for` loop" from the nearest keyword can point to a different statement.

### Representation (2026-12-07)

```rust
pub enum ErrorCode {
    Lex, Syn, Ast, Sem, Tac, Jvm, Opt, Other,
}

pub enum CompileError {
    Lex     { line: Option<usize>, col: Option<usize>, text: String },
    Parse   { line: Option<usize>, col: Option<usize>, found: String },
    AST     { line: Option<usize>, col: Option<usize>, message: String },
    Resolve { line: Option<usize>, col: Option<usize>, message: String },
    Type    { line: Option<usize>, col: Option<usize>, message: String },
    Tac     { line: Option<usize>, col: Option<usize>, message: String },
    Jvm     { line: Option<usize>, col: Option<usize>, message: String },
    Opt     { line: Option<usize>, col: Option<usize>, message: String },
    Other   { line: Option<usize>, col: Option<usize>, message: String },
}

pub enum ActionError {
    ConversionError,
    BadStringError { line: usize, col: usize, message: String },
}
```

- **Plain-value `CompileError`:** Every variant stores optional 1-based `line` and `col` numbers plus plain strings. `from_lrpar`, `from_resolve`, and `from_type` in `src/error.rs` are the only functions that read `lrpar` and `lrlex` APIs (`span`, `lexeme`, `line_col`, `span_str`).
- **Nullable locations:** File-level errors with an empty `0..0` span (such as a missing `main` function) map to `line: None, col: None` in `from_type`. JSON logs serialize `None` as `null`, and `report` skips source-line slicing to avoid index underflow.
- **Separate `ActionError`:** Grammar actions in `src/specs/parser.y` return `Result<T, ActionError>` and propagate failures with `?`. `ActionError::ConversionError` occurs when `lrpar` inserts a synthetic token during syntax recovery; `into_compile_error` maps it to `None` so it never duplicates the `ParseError` already in `errs`.
- **Separate semantic errors:** `src/symbol/` keeps `ResolveError` and `src/typeck/` keeps `TypeError` with raw `lrpar::Span` values so semantic passes do not depend on `lrlex`.

Known limits: a tab in the source line shifts the `^` marker to the wrong column. Because grammar actions short-circuit with `?`, only the first `BadStringError` in a file propagates out, and syntax errors in `errs` exit before `BadStringError` is inspected.

Since: 2026-11-17
