# UPL Compiler

A compiler for the **UPL** programming language written in Rust, targeting the Java Virtual Machine (JVM) via direct binary `.class` generation (JVMS version 49.0 / Java 5.0 — no Jasmin or external assembler required).

```text
source (.upl)
  └─▶ Lexer & LR(1) Parser (grmtools) ──▶ AST
        └─▶ Symbol Resolver ──▶ Type Checker
              └─▶ TAC Generator (Quadruples)
                    └─▶ [optional: -O / --opt TAC Optimizer]
                          └─▶ Direct JVM Bytecode Assembler ──▶ .class ──▶ java
```

---

## Prerequisites

- **Rust toolchain** (Edition 2024 — Rust 1.85+ with `cargo`): install via [rustup.rs](https://rustup.rs/)
- **Java (JDK 8+)** — `java` to execute compiled `.class` files (and `javap` if you want to inspect disassembled JVM bytecode)

Verify both are installed:

```bash
rustc --version
cargo --version
java -version
```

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
compiler <file.upl> [-o <output>] [-O|--opt] [--ast] [--tac] [--tokens]
```

*(When invoking through Cargo, separate Cargo flags from compiler flags with `--`: `cargo run -- <args>`.)*

> **Note:** Input source files must have the `.upl` extension.

### Options

| Flag | Description |
|:---|:---|
| `-o <output>` | Write the compiled JVM bytecode to `<output>` (`.class` is appended if omitted). The JVM class name is taken from the output file stem (e.g., `-o out/Demo.class` defines class `Demo`). Parent directories must already exist. |
| `-O`, `--opt` | Run the TAC optimizer (constant folding, algebraic simplification, local copy/constant propagation, local CSE, CFG cleanup, global liveness DCE, and slot compaction) before printing TAC or assembling `.class`. |
| `--ast` | Print the parsed Abstract Syntax Tree (AST). Skips `.class` emission unless `-o` is also passed. |
| `--tac` | Print the Three-Address Code (TAC) quadruple IR. Combine with `--opt` / `-O` to print optimized TAC. Skips `.class` emission unless `-o` is also passed. |
| `--tokens` | Lex the source file and print the token stream, then exit without parsing or compiling. |

### Default `.class` naming (when `-o` is omitted)

When neither `--ast`, `--tac`, nor `--tokens` is given, the compiler writes `<ClassName>.class` in the current working directory. `<ClassName>` is derived from the input filename stem (non-alphanumeric characters become `_`, and names starting with a digit are prefixed with `Upl_` so they are valid JVM class names — for example, `tests/tac/01_expr_and_swap.upl` produces `Upl_01_expr_and_swap.class`).

---

## Examples

### Compile and run a `.upl` program on the JVM

```bash
# 1. Compile to a .class file (default name in current directory)
cargo run -- tests/tac/01_expr_and_swap.upl
java Upl_01_expr_and_swap

# 2. Compile to a custom path and class name
mkdir -p out
cargo run -- tests/tac/04_functions_and_globals.upl -o out/FuncsDemo.class
java -cp out FuncsDemo

# 3. Compile with TAC optimizations enabled
cargo run -- tests/opt/01_cse_and_algebra.upl --opt -o out/CseDemo.class
java -cp out CseDemo
```

### Inspect compiler stages (`--tokens`, `--ast`, `--tac`, `--opt`)

```bash
# Token stream
cargo run -- tests/tac/01_expr_and_swap.upl --tokens

# Abstract Syntax Tree
cargo run -- tests/tac/01_expr_and_swap.upl --ast

# Three-Address Code (unoptimized)
cargo run -- tests/opt/01_cse_and_algebra.upl --tac

# Three-Address Code (optimized)
cargo run -- tests/opt/01_cse_and_algebra.upl --tac --opt

# Side-by-side TAC diff (before vs. after optimization)
diff -u <(cargo run -q -- tests/opt/01_cse_and_algebra.upl --tac) \
        <(cargo run -q -- tests/opt/01_cse_and_algebra.upl --tac --opt)
```

### Emit both `.tac` and `.class` together

Passing `-o` alongside `--tac` writes the `.class` file while printing TAC to stdout:

```bash
cargo run -q -- tests/tac/03_loops.upl --tac -o out/Loops.class > out/Loops.tac
java -cp out Loops
```

### Inspect generated JVM bytecode

```bash
javap -c -p out/CseDemo.class   # bytecode disassembly
javap -v -p out/CseDemo.class   # constant pool, max_stack, max_locals
```

### Run pre-generated samples

```bash
java -cp samples Upl_01_expr_and_swap
java -cp samples Upl_02_scopes_and_if
java -cp samples Upl_03_loops
java -cp samples Upl_04_functions_and_globals
java -cp samples Upl_05_optimizable
```

---

## Running Tests

The test suite runs semantic analysis, TAC generation, TAC optimization, and end-to-end JVM execution tests (requires `java` on `PATH`):

```bash
# Run all tests
cargo test

# Run tests for a specific compiler stage
cargo test typeck::tests
cargo test tac::tests
cargo test opt::tests
cargo test assembler::tests
```

---

## Project Structure

```text
compiler/
├── Cargo.toml            # Package metadata and grmtools (lrlex/lrpar/cfgrammar) deps
├── src/
│   ├── build.rs          # Build script compiling lexer.l and parser.y
│   ├── specs/
│   │   ├── lexer.l       # Lexical specification
│   │   └── parser.y      # LR(1) grammar and AST construction actions
│   ├── ast.rs            # AST node definitions
│   ├── ast_print.rs      # Tree printer (--ast)
│   ├── error.rs          # Multi-stage error formatting with source spans
│   ├── symbol.rs         # Symbol table and name/scope resolution
│   ├── typeck.rs         # Two-pass type checker and main() validator
│   ├── tac.rs            # Dragon Book §6.2 quadruple TAC generator & printer
│   ├── opt.rs            # Fixed-point TAC optimizer (-O / --opt)
│   ├── assembler.rs      # Direct binary JVM .class assembler (JVMS v49.0)
│   └── main.rs           # CLI driver
├── tests/
│   ├── tac/              # End-to-end UPL programs covering language features
│   └── opt/              # Non-trivial before/after optimization test programs
├── samples/              # Pre-generated sample .tac and .class files
└── docs/
    ├── grammar.md        # Language grammar overview
    └── spec/             # Stage-by-stage technical specifications (see docs/spec/README.md)
```
