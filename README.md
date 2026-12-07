# UPL Compiler

A compiler for the **UPL** programming language written in Rust, targeting the Java Virtual Machine (JVM) via Jasmin assembly (`.j`) assembled to `.class` bytecode with `tools/jasmin.jar`.

```text
source (.upl)
  └─▶ Lexer & LR(1) Parser (grmtools) ──▶ AST
        └─▶ Symbol Resolver ──▶ Type Checker
              └─▶ TAC Generator (Quadruples) ──▶ <stem>.tac
                    └─▶ [optional: -O / --opt TAC Optimizer]
                          └─▶ Jasmin Emitter & Assembler ──▶ <stem>.j, <stem>.class ──▶ java
  (every run also writes structured UTF-8 JSON to <stem>.log)
```

---

## Prerequisites

- **Rust toolchain** (Edition 2024 — Rust 1.85+ with `cargo`): install via [rustup.rs](https://rustup.rs/)
- **Java (JDK 8+)** — `java` to run `tools/jasmin.jar` during compilation and execute compiled `.class` files (`javap` is optional for bytecode inspection)

Verify both are installed:

```bash
rustc --version
cargo --version
java -version
```

The compiler locates `tools/jasmin.jar` automatically; set the `JASMIN_JAR` environment variable to override its path.

---

## Installation & Building

Clone the repository and build with Cargo:

```bash
git clone https://github.com/Oxigo-1212/compiler.git
cd compiler

# Debug build (faster compilation)
cargo build

# Release build (optimized compiler binary at ./target/release/compiler)
cargo build --release
```

*(Optional)* Install the `compiler` binary into your Cargo `PATH` (`~/.cargo/bin`):

```bash
cargo install --path .
```

---

## Usage & CLI Options

```text
compiler <file.upl> [-o <output>] [-O|--opt] [--ast] [--tac] [--jasmin] [--tokens]
```

*(When invoking through Cargo, separate Cargo flags from compiler flags with `--`: `cargo run -- <args>`.)*

> **Note:** Input source files must have the `.upl` extension. Compilation runs non-interactively and exits with code `0` on success or `1` on failure.

### Options

| Flag | Description |
| :--- | :--- |
| `-o <output>` | Write the compiled JVM bytecode to `<output>` (`.class` is appended if omitted). The JVM class name is taken from the output file stem (for example, `-o out/Demo.class` defines class `Demo`). Parent directories must already exist. |
| `-O`, `--opt` | Run the TAC optimizer (constant folding, algebraic simplification, local copy/constant propagation, local CSE, CFG cleanup, global liveness DCE, and slot compaction) before emitting `.tac`, `.j`, `.log`, or `.class`. |
| `--ast` | Print the parsed Abstract Syntax Tree (AST) to stdout. Skips `.j`/`.class` emission unless `-o` is also passed. |
| `--tac` | Print the Three-Address Code (TAC) quadruple IR to stdout. Combine with `--opt` / `-O` to print optimized TAC. Skips `.j`/`.class` emission unless `-o` is also passed. |
| `--jasmin` | Print the generated Jasmin assembly (`.j`) to stdout. Skips `.class` assembly unless `-o` is also passed. |
| `--tokens` | Lex the source file and print the token stream, then exit without parsing or compiling. |

### Default Output Files

Running `compiler <path>/<stem>.upl` generates output files in the **same directory as the input source file**:

| Output file | Description | When generated |
| :--- | :--- | :--- |
| `<stem>.log` | Compilation log in UTF-8 JSON format | Always (both success and failure) |
| `<stem>.tac` | Three-Address Code (TAC) text | Only when semantic analysis and TAC generation succeed |
| `<stem>.j` | Jasmin assembly code | Only when bytecode emission runs and succeeds |
| `<stem>.class` | JVM bytecode | Only when Jasmin assembly succeeds |

The JVM class name is derived from `<stem>` (non-alphanumeric characters become `_`, and names starting with a digit are prefixed with `Upl_` so they are valid JVM class names—for example, `test01.upl` produces class `test01`, while `01_expr_and_swap.upl` produces `Upl_01_expr_and_swap`).

### Compilation Log Format (`.log`)

Every compilation writes valid UTF-8 JSON with five top-level fields: `source`, `status` (`"success"` or `"failed"`), `errors`, `symbols`, and `tac`.

- **Errors:** Each entry has `code` (`LEX`, `SYN`, `AST`, `SEM`, `TAC`, `JVM`, `OPT`, or `OTH`), 1-based `line` (or `null` when unavailable), and `message`.
- **Symbols:** Array of `{"id", "name", "type", "scope", "line"}` entries preserved even when semantic analysis fails, or `null` if compilation failed before name resolution.
- **TAC:** Array of four-element quadruples `[op, arg1, arg2, result]`, or `null` if TAC was not generated.

---

## Examples

### Compile and run a `.upl` program on the JVM

```bash
# 1. Compile with default outputs in the input file's directory
cargo run -- tests/tac/01_expr_and_swap.upl
java -cp tests/tac Upl_01_expr_and_swap

# 2. Compile to a custom .class path and class name
mkdir -p out
cargo run -- tests/tac/04_functions_and_globals.upl -o out/FuncsDemo.class
java -cp out FuncsDemo

# 3. Compile with TAC optimizations enabled
cargo run -- tests/opt/01_cse_and_algebra.upl --opt -o out/CseDemo.class
java -cp out CseDemo
```

### Inspect compiler stages (`--tokens`, `--ast`, `--tac`, `--jasmin`, `--opt`)

```bash
# Token stream
cargo run -- tests/tac/01_expr_and_swap.upl --tokens

# Abstract Syntax Tree
cargo run -- tests/tac/01_expr_and_swap.upl --ast

# Three-Address Code (unoptimized vs. optimized)
cargo run -- tests/opt/01_cse_and_algebra.upl --tac
cargo run -- tests/opt/01_cse_and_algebra.upl --tac --opt

# Jasmin assembly
cargo run -- tests/tac/01_expr_and_swap.upl --jasmin

# Side-by-side TAC diff (before vs. after optimization)
diff -u <(cargo run -q -- tests/opt/01_cse_and_algebra.upl --tac) \
        <(cargo run -q -- tests/opt/01_cse_and_algebra.upl --tac --opt)
```

### Inspect generated JVM bytecode

```bash
javap -c -p out/CseDemo.class   # bytecode disassembly
javap -v -p out/CseDemo.class   # constant pool, max_stack, max_locals
```

---

## Running Tests

The test suite covers error classification, JSON log serialization, semantic analysis, TAC generation, TAC optimization, and end-to-end Jasmin/JVM execution (requires `java` on `PATH`):

```bash
# Run all tests
cargo test

# Run tests for a specific module
cargo test tests::error
cargo test tests::log
cargo test tests::typeck
cargo test tests::tac
cargo test tests::opt
cargo test tests::jasmin
```

---

## Project Structure

```text
compiler/
├── Cargo.toml            # Package metadata and grmtools (lrlex/lrpar/cfgrammar) deps
├── tools/
│   └── jasmin.jar        # Jasmin assembler invoked to build .class files
├── src/
│   ├── build.rs          # Build script compiling lexer.l and parser.y
│   ├── specs/
│   │   ├── lexer.l       # Lexical specification
│   │   └── parser.y      # LR(1) grammar and AST construction actions
│   ├── ast.rs            # AST node definitions
│   ├── ast_print.rs      # Tree printer (--ast)
│   ├── error.rs          # Classified error model (LEX..OTH) and stderr reporter
│   ├── log.rs            # UTF-8 JSON compilation log writer (.log)
│   ├── symbol/           # Unified SymbolId table and lexical scope resolver
│   ├── typeck/           # Two-pass type checker and main() validator
│   ├── tac/              # Dragon Book §6.2 quadruple TAC generator and formatter
│   ├── opt.rs            # Fixed-point TAC optimizer (-O / --opt)
│   ├── jasmin/           # Jasmin assembly emitter (.j) and .class driver
│   ├── tests/            # Unit and integration tests (error, log, typeck, tac, opt, jasmin)
│   └── main.rs           # Single-exit CLI driver
├── tests/
│   ├── errors/           # Semantic error test cases (scope, duplicate, type, mutability)
│   ├── tac/              # End-to-end UPL programs covering language features
│   └── opt/              # Non-trivial before/after optimization test programs
└── docs/
    ├── grammar.md        # Language grammar overview
    └── spec/             # Stage-by-stage technical specifications (see docs/spec/README.md)
```
