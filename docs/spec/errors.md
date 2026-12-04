# Errors

Purpose: defines how the UPL compiler represents, converts, and reports lexer, parser, Abstract Syntax Tree (AST) action, and name-resolution errors.

Reader: developers of the UPL compiler frontend.

Updated: 2026-12-04.

## error-report

Source: `@doc: error-report` in `src/error.rs`

Used by: `main` in `src/main.rs`, for lexer and parser errors from `parser_y::parse`, AST-action errors from `ActionError`, and name-resolution errors from `Resolver::resolve`.

### Definition

Each compile error is converted to a `CompileError` and printed to stderr in rustc style. When any error is reported in a phase, the compiler exits with code 1.

```
error: unexpected '}'
 --> parse.upl:1:28
  |
1 | fn main() { let x: int = 2 }
  |                            ^
```

- **Lexer error (`CompileError::Lex`):** Reported when no token rule matches (`error: unknown character '$'`).
- **Parser error (`CompileError::Parse`):** Reported when tokens do not fit the grammar (`error: unexpected <token>`, or `unexpected end of file`). Repair suggestions from `lrpar` are not printed.
- **AST-action error (`CompileError::AST`):** Reported when a grammar action fails after parsing succeeds with no `lrpar` errors (for example, an invalid string escape in `unescape`).
- **Name-resolution error (`CompileError::Resolve`):** Reported for every `ResolveError` collected by `Resolver::resolve` (`unresolved name '<name>'`, `duplicate definition '<name>'`, `duplicate parameter '<name>'`).

The `-->` line and the `^` show where the phase located the error. For a missing `;` at the end of a line, `lrpar` notices the error at the next token, often on the next line.

### Pipeline order

`main` in `src/main.rs` reports errors phase by phase:

1. **Report `lrpar` errors:** Convert every `LexParseError` in `errs` with `CompileError::from_lrpar`, print each one, and exit with code 1 if `errs` is non-empty.
2. **Report AST-action error:** If `errs` is empty and `result` is `Some(Err(err))`, convert `err` with `ActionError::into_compile_error`, print it if `Some`, and exit with code 1. If `result` is `None`, exit with code 1.
3. **Report name-resolution errors:** If `result` is `Some(Ok(tree))`, run `Resolver::resolve(&tree)`, convert every `ResolveError` with `CompileError::from_resolve`, print each one, and exit with code 1 if `resolver.errors` is non-empty.

### Intention

The rustc layout shows each error beside its source line so readers can locate the fault directly.

For syntax errors, the message reports only what `lrpar` found. Because `lrpar` owns parsing and error recovery, any extra guess can mislead:

- **No single "expected" token:** `lrpar` often finds several repairs of equal cost, and picking one misleads (`for i in range 1..3` once printed `expected '%'`).
- **No inferred statement context:** Guessing context such as "in this `for` loop" from the nearest keyword can point to a different statement.

### Representation (2026-12-04)

```rust
pub enum CompileError {
    Lex     { line: usize, col: usize, text: String },
    Parse   { line: usize, col: usize, found: String },
    AST     { line: usize, col: usize, message: String },
    Resolve { line: usize, col: usize, message: String },
}

pub enum ActionError {
    ConversionError,
    BadStringError { line: usize, col: usize, message: String },
}
```

- **Plain-value `CompileError`:** Every variant holds plain `line`, `col`, and `String` values. `CompileError::from_lrpar` and `CompileError::from_resolve` in `src/error.rs` are the only places that read `lrpar` and `lrlex` APIs (`span`, `lexeme`, `line_col`, `span_str`). `CompileError::report` prints any variant without depending on `lrpar`.
- **Separate `ActionError`:** Grammar actions in `src/specs/parser.y` return `Result<T, ActionError>` and propagate failures with `?`. `ActionError::ConversionError` occurs when `lrpar` inserts a synthetic token during syntax recovery; `ActionError::into_compile_error` maps it to `None` so it never duplicates the `ParseError` already in `errs`. `ActionError::BadStringError` maps to `Some(CompileError::AST { .. })`.
- **Separate `ResolveError`:** `src/symbol.rs` keeps `ResolveError` with raw `lrpar::Span` values so name resolution does not depend on the lexer. `CompileError::from_resolve` translates each `Span` to `(line, col)` via `lexer.line_col(span)`.

Known limits: a tab in the source line shifts the `^` marker to the wrong column. Because grammar actions short-circuit with `?`, only the first `BadStringError` in a file propagates out, and syntax errors in `errs` exit before `BadStringError` is inspected.

Since: 2026-11-17
