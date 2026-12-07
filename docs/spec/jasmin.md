# Jasmin backend (JVM)

Purpose: defines how the UPL compiler translates Three-Address Code (TAC) into Jasmin assembly (`.j`) and assembles executable Java Virtual Machine (JVM) `.class` files.

Reader: developers of the UPL compiler.

Updated: 2026-12-07.

This page has no `@doc:` tag of its own. Code generation is implemented in `src/jasmin/` (`mod.rs`, `jasmin.rs`, `ir.rs`, `emit.rs`, `format.rs`) and runs after TAC generation ([tac.md](tac.md)) and optional optimization ([optimizer.md](optimizer.md)).

Sections:

- [Definition](#definition)
- [Module layout and pipeline](#module-layout-and-pipeline)
- [Basic-block decoding](#basic-block-decoding)
- [Type descriptors and local slot mapping](#type-descriptors-and-local-slot-mapping)
- [TAC-to-Jasmin instruction lowering](#tac-to-jasmin-instruction-lowering)
- [Operand stack management](#operand-stack-management)
- [Test cases](#test-cases)
- [Design reasons](#design-reasons)

## Definition

### Intuition

The JVM executes stack-based bytecode stored in `.class` files. Writing Jasmin assembly (`.j`) lets the compiler translate every TAC quadruple into explicit JVM mnemonics (`iload`, `istore`, `iadd`, `if_icmplt`, `invokestatic`, `invokevirtual`) while delegating binary class-file encoding and constant-pool serialization to `tools/jasmin.jar`.

### Pipeline position

```text
AST (src/ast.rs)
  └─▶ Resolver (src/symbol/)
        └─▶ TypeChecker (src/typeck/)
              └─▶ TacGen (src/tac/)
                    └─▶ [optional: opt::optimize (src/opt.rs)]
                          └─▶ Jasmin backend (src/jasmin/) ──▶ <ClassName>.j ──▶ jasmin.jar ──▶ <ClassName>.class
```

## Module layout and pipeline

| File | Responsibility |
| :--- | :--- |
| `src/jasmin/mod.rs` | Public exports `emit_jasmin` and `compile_to_class`. |
| `src/jasmin/jasmin.rs` | Class header, fields, default `<init>`, `<clinit>` for globals, method emission driver, and `java -jar tools/jasmin.jar` invocation. |
| `src/jasmin/ir.rs` | Decodes flat TAC quadruples into typed `BasicBlock`, `Instr`, `Terminator`, `Place`, and `Value` nodes. |
| `src/jasmin/emit.rs` | Maps locals and temporaries to JVM slots, tracks stack height, and emits Jasmin instructions per basic block. |
| `src/jasmin/format.rs` | JVM type/method descriptors, optimal integer constant instructions, and Jasmin string escaping. |

`compile_to_class(program, class_name, out_path)` writes `<class_name>.j` next to `out_path`, runs `java -jar <jasmin.jar> -d <out_dir> <j_path>`, and renames the output if `-o` requested a different `.class` stem. It resolves `jasmin.jar` from `JASMIN_JAR`, then `tools/jasmin.jar`, then `CARGO_MANIFEST_DIR/tools/jasmin.jar`. Any assembly failure is returned as `Err(String)` and recorded as `CompileError::Jvm` (`JVM`).

## Basic-block decoding

`decode_function` in `src/jasmin/ir.rs` converts each `TacFunction`'s flat `Vec<Quad>` into a `Vec<BasicBlock>` before emitting instructions:

- **Control-flow grouping:** `TacOp::Label` starts a new block; `Goto`, `IfTrue`, `IfFalse`, and `Return` close the current block with an explicit `Terminator` (`Branch`, `CondBranch`, `Return`, or `Unreachable`).
- **Call argument grouping:** `TacOp::Param` quads accumulate in `pending_args` and drain into `Instr::Call { callee, args, ret_ty, dst }` when `TacOp::Call` arrives.
- **Storage classification:** `decode_place` classifies each `Operand::Var` as `Place::Local` (present in `func.var_types`) or `Place::Global` (module-level static field), and `Operand::Temp(id)` as `Place::Temp(id)`.

## Type descriptors and local slot mapping

### JVM descriptors (`src/jasmin/format.rs`)

| UPL `Ty` | JVM descriptor | Load / store prefix |
| :--- | :--- | :--- |
| `Ty::Int` | `I` | `iload` / `istore` |
| `Ty::Bool` | `Z` (represented as `0` / `1`) | `iload` / `istore` |
| `Ty::Str` | `Ljava/lang/String;` | `aload` / `astore` |
| `Ty::Void` | `V` | `return` |

`main` always uses `public static main([Ljava/lang/String;)V`. All other functions emit `static <name>(<params>)<ret>`. Module-level globals emit `.field static <name> <desc>` and initialize inside `<clinit>()V`.

### Local variable slots (`MethodBuf::new` in `src/jasmin/emit.rs`)

Slots are assigned deterministically in one pass per method:

1. **Slot `0` in `main`:** Reserved for `String[] args` (`next = 1` for `main`, `0` for all other static methods).
2. **Parameters:** Each `(name, _)` in `func.params` receives the next slot in parameter order.
3. **Local variables:** Remaining keys in `func.var_types` are sorted by name and assigned consecutive slots.
4. **TAC temporaries:** Each temporary `0..func.temp_types.len()` receives the next slot in `temp_slots`.

The final counter value is emitted as `.limit locals <max_locals>`.

## TAC-to-Jasmin instruction lowering

| `Instr` / `Terminator` | Emitted Jasmin instructions |
| :--- | :--- |
| Integer constants | `iconst_m1`, `iconst_0..5`, `bipush`, `sipush`, or `ldc <n>` (`int_const_insn`). |
| Boolean / string literals | `iconst_0` / `iconst_1`; `ldc "<escaped>"`. |
| `Assign` | Load `src` (`iload`/`aload`/`getstatic`), store `dst` (`istore`/`astore`/`putstatic`). |
| `Neg` / `Not` | `ineg`; `iconst_1` followed by `ixor`. |
| `Arith` (`Add Sub Mul Div Rem`) | Load `lhs`, load `rhs`, emit `iadd` / `isub` / `imul` / `idiv` / `irem`, store `dst`. |
| `Compare` (`int` / `bool`) | Load `lhs` and `rhs`, branch with `if_icmp{eq,ne,lt,le,gt,ge}` to `CMP_T_<id>`, emit `iconst_0`, `goto CMP_E_<id>`, label `CMP_T_<id>`, `iconst_1`, label `CMP_E_<id>`, store `dst`. |
| `Compare` (`str`) | Load `lhs` and `rhs`, `invokevirtual java/lang/String/equals(Ljava/lang/Object;)Z` (plus `iconst_1` + `ixor` for `Ne`), store `dst`. |
| `Print` | `getstatic java/lang/System/out Ljava/io/PrintStream;`, load `val`, `invokevirtual java/io/PrintStream/println(<desc>)V`. |
| `Call` | Load each argument in order, `invokestatic <ClassName>/<callee><desc>`, store return value if `dst` is `Some`. |
| `Branch(target)` | `goto <target>` (omitted when `target` is the immediately following block). |
| `CondBranch` | Load `cond`, emit `ifne` / `ifeq` (eliding redundant `goto` when the fall-through matches the next block). |
| `Return` | `ireturn` (`Int`/`Bool`), `areturn` (`Str`), or `return` (`Void`). |

## Operand stack management

`MethodBuf` tracks `cur_stack: i32` and `max_stack: i32` on every instruction via `emit(line, delta)`:

- Each push (load, constant, `getstatic`) adds `+1`; binary operations, stores, and `putstatic` subtract `-1` or `-2`; `invokestatic` adjusts by `ret_slots - arg_count`.
- `max_stack` records the high-water mark of `cur_stack` across the method body and is emitted as `.limit stack <max_stack>` before the buffered instructions.

## Test cases

Integration tests in `src/tests/jasmin.rs` and `src/tests/opt.rs` compile UPL programs through `compile_to_class`, execute the resulting `.class` files with `java`, and check stdout:

- **Expressions and swaps:** `tests/tac/01_expr_and_swap.upl` (`exec_expr_and_swap`).
- **Scopes and `if`/`else`:** `tests/tac/02_scopes_and_if.upl` (`exec_scopes_and_if`).
- **Loops (`while`, `do ... while`, `for`, `break`, `continue`):** `tests/tac/03_loops.upl` (`exec_loops`).
- **Functions, globals, and recursion:** `tests/tac/04_functions_and_globals.upl` (`exec_functions_globals_and_recursion`).
- **Large integers, strings, and short-circuit logic:** `exec_large_ints_strings_and_short_circuit`.

## Design reasons

- **Explicit basic-block decode before emission:** Separating `decode_function` (`ir.rs`) from instruction formatting (`emit.rs`) lets fall-through branch elision and call-argument grouping stay independent of Jasmin syntax.
- **Buffer method body before header:** Tracking `max_stack` while emitting into `MethodBuf.body` lets `emit_method` write the exact `.limit stack` and `.limit locals` directives above the instructions in a single pass.
- **Jasmin assembly via `tools/jasmin.jar`:** Produces human-readable `.j` files required by Assignment 02 Option A while keeping every TAC-to-JVM instruction translation implemented directly in `src/jasmin/`.

Since: 2026-12-07
