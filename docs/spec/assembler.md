# JVM bytecode assembler (Option B)

Purpose: defines how the UPL compiler translates Three-Address Code (TAC) directly into a binary JVM `.class` file (Option B: direct bytecode generation without an external assembler).

Reader: developers of the UPL compiler.

Updated: 2026-12-06.

This page has no `@doc:` tag of its own. Bytecode generation runs after TAC generation ([tac.md](tac.md)) and optional TAC optimization ([optimizer.md](optimizer.md)). It reads `TacProgram` and emits a standalone `.class` file runnable directly with `java`.

Sections:

- [Definition](#definition)
- [Class file layout](#class-file-layout)
- [Constant pool](#constant-pool)
- [Type descriptors and local slot mapping](#type-descriptors-and-local-slot-mapping)
- [TAC-to-JVM instruction lowering](#tac-to-jvm-instruction-lowering)
- [Label backpatching](#label-backpatching)
- [Operand stack management](#operand-stack-management)
- [CLI integration](#cli-integration)
- [Test cases](#test-cases)
- [Design reasons](#design-reasons)

## Definition

### Intuition

A `.class` file is a big-endian binary format defined by the Java Virtual Machine Specification (JVMS, Chapter 4). Rather than emitting intermediate text for an external assembler (Option A: Jasmin), the compiler serializes the constant pool, static fields, methods, and JVM bytecode bytes directly from Rust into `<ClassName>.class`.

### Pipeline position

```text
AST (src/ast.rs)
  └─▶ Resolver (src/symbol.rs)
        └─▶ TypeChecker (src/typeck.rs)
              └─▶ TacGen (src/tac.rs)
                    └─▶ [optional TAC optimizer (src/opt.rs)]
                          └─▶ Assembler (src/assembler.rs) ──▶ <ClassName>.class ──▶ java <ClassName>
```

### Target JVM version

The generator emits **major version `49`, minor version `0` (Java 5.0 / `0x0031`)**:

- Runs on every modern JVM (Java 8, 11, 17, 21+).
- Uses the JVM's classic type-inference verifier (JVMS §4.10.2), so methods do **not** require `StackMapTable` attributes on branch and loop targets.

## Class file layout

Every UPL source file compiles into one public class inheriting from `java/lang/Object`:

```text
ClassFile {
    u4             magic;                  // 0xCAFEBABE
    u2             minor_version;          // 0
    u2             major_version;          // 49 (Java 5.0)
    u2             constant_pool_count;    // entries.len() + 1
    cp_info        constant_pool[...];     // 1-indexed pool entries
    u2             access_flags;           // ACC_PUBLIC | ACC_SUPER (0x0021)
    u2             this_class;             // CONSTANT_Class -> <ClassName>
    u2             super_class;            // CONSTANT_Class -> "java/lang/Object"
    u2             interfaces_count;       // 0
    u2             fields_count;           // program.globals.len()
    field_info     fields[...];            // static fields for module globals
    u2             methods_count;          // functions + optional <clinit>
    method_info    methods[...];           // main, helper static methods, <clinit>
    u2             attributes_count;       // 0
}
```

### Fields and methods emitted

| Source in `TacProgram` | JVM member | Access flags | Descriptor |
|:---|:---|:---|:---|
| Each `(name, ty)` in `program.globals` | Static field `name` | `ACC_PUBLIC \| ACC_STATIC` (`0x0009`) | `ty_descriptor(ty)` |
| `program.init_quads` (when non-empty) | Static initializer `<clinit>` | `ACC_STATIC` (`0x0008`) | `()V` |
| `TacFunction` named `"main"` | Entry point `main` | `ACC_PUBLIC \| ACC_STATIC` (`0x0009`) | `([Ljava/lang/String;)V` |
| Every other `TacFunction` (including lifted nested `fn`s) | Static method `func.name` | `ACC_PUBLIC \| ACC_STATIC` (`0x0009`) | `(<param_descs>)<ret_desc>` |

Each method carries a single `Code` attribute (JVMS §4.7.3):

```text
Code_attribute {
    u2 attribute_name_index;     // Utf8("Code")
    u4 attribute_length;         // 12 + code.len()
    u2 max_stack;                // peak operand stack depth
    u2 max_locals;               // total local variable slots
    u4 code_length;              // code.len()
    u1 code[code_length];        // raw JVM bytecode bytes
    u2 exception_table_length;   // 0
    u2 attributes_count;         // 0
}
```

## Constant pool

`ConstantPool` stores 1-indexed entries (`u16` indices starting at `1`; `constant_pool_count = entries.len() + 1`) and deduplicates identical entries so repeated literals, fields, and method references share one index.

| Tag | Kind | Payload | Used for |
|---:|:---|:---|:---|
| `1` | `CONSTANT_Utf8` | `u2 len`, `u1 bytes[len]` | Names, descriptors, `"Code"`, string contents |
| `3` | `CONSTANT_Integer` | `i4` (big-endian `i32`) | Integer literals outside `i16` range (`ldc` / `ldc_w`) |
| `7` | `CONSTANT_Class` | `u2 name_index` | `<ClassName>`, `java/lang/Object`, `java/lang/System`, `java/io/PrintStream`, `java/lang/String` |
| `8` | `CONSTANT_String` | `u2 string_index` | `Operand::Str` literals (`ldc` / `ldc_w`) |
| `9` | `CONSTANT_Fieldref` | `u2 class_idx`, `u2 nat_idx` | `System.out`, module globals (`getstatic` / `putstatic`) |
| `10` | `CONSTANT_Methodref` | `u2 class_idx`, `u2 nat_idx` | `PrintStream.println`, `String.equals`, UPL `invokestatic` calls |
| `12` | `CONSTANT_NameAndType` | `u2 name_idx`, `u2 desc_idx` | Member name + JVM descriptor pair |

## Type descriptors and local slot mapping

### JVM type representation

All UPL v1 scalar types are Category 1 (1 local slot, 1 operand stack word):

| UPL `Ty` | JVM descriptor | Runtime representation | Load / store family | Return opcode |
|:---|:---|:---|:---|:---|
| `Ty::Int` | `I` | 32-bit signed `int` | `iload` / `istore` | `ireturn` (`0xAC`) |
| `Ty::Bool` | `Z` | `int` (`0` = `false`, `1` = `true`) | `iload` / `istore` | `ireturn` (`0xAC`) |
| `Ty::Str` | `Ljava/lang/String;` | Object reference | `aload` / `astore` | `areturn` (`0xB0`) |
| `Ty::Void` | `V` | No value | — | `return` (`0xB1`) |

### Local variable slot layout per method

Because TAC already renamed variables in different scopes to unique identifiers (`x_0`, `x_1`, ...) and numbered temporaries (`t0`, `t1`, ...), slot allocation needs no scope tracking:

1. **Reserved / parameter slots:**
   - In `main`: slot `0` is reserved by the JVM for `String[] args`; `next_slot = 1`.
   - In `<clinit>`: no parameters; `next_slot = 0`.
   - In all other functions: `func.params[i]` gets slot `i`; `next_slot = func.params.len()`.
2. **Local variable slots:** Every variable in `func.var_types` not already assigned as a parameter (sorted by name for deterministic output) receives the next slot (`var_slots[name] = next_slot`).
3. **Temporary slots:** Every temporary `id` in `0..func.temp_types.len()` receives the next slot (`temp_slots[id] = next_slot`).
4. **`max_locals`:** Set to `next_slot`.

### Compact load/store encoding

| Slot range | `int` / `bool` load | `int` / `bool` store | `str` load | `str` store |
|:---|:---|:---|:---|:---|
| `0..=3` | `iload_0..3` (`0x1A..0x1D`) | `istore_0..3` (`0x3B..0x3E`) | `aload_0..3` (`0x2A..0x2D`) | `astore_0..3` (`0x4B..0x4E`) |
| `4..=255` | `iload u1` (`0x15`) | `istore u1` (`0x36`) | `aload u1` (`0x19`) | `astore u1` (`0x3A`) |
| `>= 256` | `wide iload u2` (`0xC4 0x15`) | `wide istore u2` (`0xC4 0x36`) | `wide aload u2` (`0xC4 0x19`) | `wide astore u2` (`0xC4 0x3A`) |

Module globals (`Operand::Var(g)` present in `program.globals`) bypass local slots and emit `getstatic` (`0xB2`, `u2`) / `putstatic` (`0xB3`, `u2`).

## TAC-to-JVM instruction lowering

### Loading constants

| Operand | Emitted JVM instruction(s) |
|:---|:---|
| `Int(-1)` | `iconst_m1` (`0x02`) |
| `Int(0..=5)` | `iconst_0..iconst_5` (`0x03..0x08`) |
| `Int(-128..=127)` | `bipush i1` (`0x10`) |
| `Int(-32768..=32767)` | `sipush i2` (`0x11`) |
| Other `Int(n)` (including `i32::MIN`) | `ldc u1` (`0x12`) or `ldc_w u2` (`0x13`) -> `CONSTANT_Integer(n)` |
| `Bool(false)` / `Bool(true)` | `iconst_0` (`0x03`) / `iconst_1` (`0x04`) |
| `Str(s)` | `ldc u1` (`0x12`) or `ldc_w u2` (`0x13`) -> `CONSTANT_String(s)` |

### Lowering each `TacOp`

| `TacOp` | Emitted JVM bytecode sequence |
|:---|:---|
| `Assign` (`res = a1`) | `load(a1)`, `store(res)` |
| `Neg` (`res = -a1`) | `load(a1)`, `ineg` (`0x74`), `store(res)` |
| `Not` (`res = !a1`) | `load(a1)`, `iconst_1` (`0x04`), `ixor` (`0x82`), `store(res)` |
| `Add` / `Sub` / `Mul` / `Div` / `Rem` | `load(a1)`, `load(a2)`, `iadd` (`0x60`) / `isub` (`0x64`) / `imul` (`0x68`) / `idiv` (`0x6C`) / `irem` (`0x70`), `store(res)` |
| `Eq` `Ne` `Lt` `Le` `Gt` `Ge` (int/bool) | `load(a1)`, `load(a2)`, `if_icmp<op> +7`, `iconst_0`, `goto +4`, `iconst_1`, `store(res)` |
| `Eq` / `Ne` (`str`) | `load(a1)`, `load(a2)`, `invokevirtual java/lang/String.equals(Ljava/lang/Object;)Z` (`0xB6`), (for `Ne`: `iconst_1`, `ixor`), `store(res)` |
| `Label(L)` | Record `label_offsets[L] = code.len()` (emits 0 bytes) |
| `Goto(L)` | `goto` (`0xA7`) + `i16` placeholder (patched in Pass 2) |
| `IfTrue(cond, L)` | `load(cond)`, `ifne` (`0x9A`, jump if `!= 0`) + `i16` placeholder |
| `IfFalse(cond, L)` | `load(cond)`, `ifeq` (`0x99`, jump if `== 0`) + `i16` placeholder |
| `Print(val)` | `getstatic java/lang/System.out Ljava/io/PrintStream;` (`0xB2`), `load(val)`, `invokevirtual java/io/PrintStream.println(<desc>)V` (`0xB6`) |
| `Param(arg)` | `load(arg)` (leaves argument on the JVM operand stack for the following `Call`) |
| `Call(fn, argc, dest)` | `invokestatic <ClassName>.<fn>(<params>)<ret>` (`0xB8`); if `Some(dest)` -> `store(dest)` |
| `Return(None)` | `return` (`0xB1`) |
| `Return(Some(val))` | `load(val)`, `ireturn` (`0xAC`) for `int`/`bool` or `areturn` (`0xB0`) for `str` |

#### Inline comparison offset layout

For `if_icmpeq` (`0x9F`), `if_icmpne` (`0xA0`), `if_icmplt` (`0xA1`), `if_icmpge` (`0xA2`), `if_icmpgt` (`0xA3`), and `if_icmple` (`0xA4`):

```text
+0: if_icmp<op> +7   // 3 bytes; branches to +7 when comparison is true
+3: iconst_0         // 1 byte; false -> 0
+4: goto +4          // 3 bytes; branches to +8 (4 + 4)
+7: iconst_1         // 1 byte; true -> 1
+8: <store(res)>     // both paths merge with 1 int on stack
```

#### `PrintStream.println` overload selection

`TacFunction::operand_ty(val, &program.globals)` determines the descriptor of `println`:

- `Ty::Int` -> `(I)V`
- `Ty::Bool` -> `(Z)V`
- `Ty::Str` -> `(Ljava/lang/String;)V`

## Label backpatching

Forward jumps (such as `ifFalse c goto L2` where `L2:` has not been emitted yet) are resolved in two passes over a method's byte buffer:

1. **Pass 1 (Emit):**
   - When lowering `TacOp::Label(id)`, store `label_offsets[id] = code.len()`.
   - When lowering `Goto`, `IfTrue`, or `IfFalse`, record `instr_pc = code.len()`, emit the 1-byte opcode + `0x0000` placeholder at `patch_pos = instr_pc + 1`, and push `(patch_pos, instr_pc, label_id)` onto `patches`.
2. **Pass 2 (Patch):**
   - For each `(patch_pos, instr_pc, label_id)` in `patches`, compute the signed 16-bit offset relative to the branch opcode's own address (JVMS §6.5):
     `offset = (label_offsets[label_id] as isize - instr_pc as isize) as i16`
   - Write `offset.to_be_bytes()` into `code[patch_pos..patch_pos + 2]`.

## Operand stack management

`MethodCode` tracks `cur_stack: u16` and `max_stack: u16` with `push(n)` / `pop(n)` helpers on every emitted instruction:

| Operation | Stack delta | Peak within quad |
|:---|:---|:---|
| `load(op)` / constant push | `+1` | — |
| `store(op)` | `-1` | — |
| `ineg` | `0` | `1` |
| `Not` (`load`, `iconst_1`, `ixor`, `store`) | `+1, +1, -1, -1` | `2` |
| Binary arithmetic / comparison | `+1, +1, -1, -1` | `2` |
| `IfTrue` / `IfFalse` (`load`, `ifne`/`ifeq`) | `+1, -1` | `1` |
| `Print` (`getstatic`, `load`, `invokevirtual`) | `+1, +1, -2` | `2` |
| `Param(arg)` | `+1` | accumulates `argc` |
| `Call(fn, argc, dest)` | `-argc + (0 or 1)`, then optional `-1` | `argc` (or `max(argc, 1)`) |
| `Return(val)` | `+1, -1` (or `0`) | `1` (or `0`) |

Because every TAC quad except a contiguous `Param ... Call` sequence begins and ends with `cur_stack == 0`, the stack height is always `0` at every `Label` and jump target. Linear tracking therefore computes the exact `max_stack` without needing a control-flow dataflow pass.

## CLI integration

[main.rs](../../src/main.rs) already parses `-o <output>`:

- **`compiler file.upl -o Out.class`** (or **`-o dir/Out`**): writes `<path>.class` with JVM class name taken from the output file stem (`Out`).
- **`compiler file.upl`** (no `-o`): writes `<ClassName>.class` in the current directory, deriving `<ClassName>` from the input file stem (or `Main` if the stem is not a valid Java identifier).
- Run the compiled program with:
  ```sh
  java -cp <dir> <ClassName>
  ```
- Inspect the generated bytecode with:
  ```sh
  javap -c -v <dir>/<ClassName>.class
  ```

## Test cases

Tests for bytecode generation must compile `.upl` programs all the way to `.class`, execute them on the JVM (`java`), and assert exact `stdout` output (plus `javap` / verifier validity):

- **Arithmetic, precedence, negation, `i32::MIN`, booleans, and swap:** [01_expr_and_swap.upl](../../tests/tac/01_expr_and_swap.upl) executes and prints expected `int` and `bool` lines.
- **Shadowed scopes, `if`/`else if`/`else`, diverging `return`, `if` without `else`, and `str`:** [02_scopes_and_if.upl](../../tests/tac/02_scopes_and_if.upl).
- **Loops (`for`, `while`, `do ... while`, `loop`, `break`, `continue`):** [03_loops.upl](../../tests/tac/03_loops.upl).
- **Module globals (`<clinit>`), recursion (`fact`), nested calls, and lifted nested `fn`:** [04_functions_and_globals.upl](../../tests/tac/04_functions_and_globals.upl).
- **Large integer constants (outside `i16`, `i32::MIN`) and string equality (`==` / `!=`):** verify `ldc` constant pool encoding and `String.equals`.

## Design reasons

- **Zero external dependencies (Option B in pure Rust).** Generating the `.class` binary directly avoids shipping or invoking `jasmin.jar` and keeps the compiler a single self-contained Rust binary.
- **Class file version `49.0` (Java 5.0).** Avoids synthesizing `StackMapTable` frames for loops and branches while remaining fully verified and executable on modern JVMs.
- **Two-pass label backpatching.** Keeps `TacGen` and TAC optimizations completely decoupled from JVM instruction byte lengths; offsets are calculated once after all optimizations finish.
- **Branchless `Not` (`iconst_1; ixor`).** Because `bool` is strictly normalized to `0` or `1`, XOR with `1` negates a boolean in 2 bytes without introducing labels or branches.
- **Exact `max_stack` via TAC quad invariant.** Keeping `Param` quads contiguous before `Call` ensures stack depth returns to `0` at every label, making `max_stack` tracking simple and bug-free.

Since: 2026-12-06
