# UPL grammar in plain words

Purpose: summarizes each UPL grammar rule in one sentence, from top-level items down to tokens, with links to `docs/spec/`.

Reader: developers of the UPL compiler frontend.

Updated: 2026-12-07.

## Levels of the language

The grammar has four levels. Each level contains the one below it.

```text
Item        fn, let, const, static   (top level of a file)
  └─ Function body = Block
       └─ Stmt     let, expr;, if/block, loops, assign, nested fn, ;
            └─ Expr        BlockLike | SimpleOperation
                 ├─ SimpleOperation   binary, unary, range, return
                 └─ BlockLike         if, { ... }
                       └─ Block ── contains Stmts again
```

1. **Operation:** `SimpleOperation` is a binary or unary operation, a range `a..b`, or `return`.
2. **Expression:** `Expr` is `SimpleOperation | BlockLike`. A block-like expression is an `if` or a `{ }` block.
3. **Statement:** A statement is one step inside a block. `SimpleOperation ';'` is `StmtKind::Semi`, and a block-like expression without `;` is `StmtKind::Expr`. `let`, loops, assignment, and nested functions are also statements.
4. **Item:** An item is a declaration at the top level of a file. Statements reach the top level only inside a function body; a standalone statement or expression at the top level is a syntax error.

The levels are recursive rather than a strict ladder:

- **Blocks inside expressions:** A block is an expression that holds statements.
- **Functions inside statements:** A statement can declare a nested function (`Stmt -> Function`).
- **Shared `Let` node:** `let` is both a top-level item and a block statement; both build the same `Let` struct.

## Program and items

- **Program:** A program is one or more top-level items; an empty file is a syntax error. [Program](spec/items.md#program)
- **Function:** `fn name(params) -> Type { body }` declares a function with an optional return type, either at the top level or nested inside a block. [Function](spec/items.md#function)
- **Const and static:** `const X: T = v;` declares an immutable module constant, and `static [mut] X: T = v;` declares a program-wide variable. [Const and static](spec/items.md#const-and-static)

## Statements

- **Statement:** A statement performs one step inside a block and produces no value. [Statement](spec/statements.md#statement)
- **Let:** `let [mut] name: Type = value;` declares a typed variable with a required initializer; `mut` allows reassignment. [Let](spec/statements.md#let)
- **Loops:** `while`, `do { ... } while cond;`, `loop`, `for x in range`, `break;`, and `continue;` are statements and produce no value. [Loops](spec/statements.md#loops)
- **Assignment:** `a, b = 1, 2;` assigns each value to the target at the same index and is a statement, not an expression. [Assignment](spec/statements.md#assignment)

## Expressions

- **Block-like:** `if` and `{ }` blocks need no `;` as statements and are never operands of binary or unary operators. [Block-like](spec/expressions.md#block-like)
- **If:** `if cond { } else { }` is an expression with optional `else` and `else if` chains. [If](spec/expressions.md#if)
- **Block:** `{ ... }` holds statements, and an optional trailing expression without `;` is the block's value. [Block](spec/expressions.md#block)

## Operations

- **Simple operations:** Non-block expressions are operator expressions, a range `a..b`, or `return` with an optional value. [Simple operation](spec/operations.md#simple-operation)
- **Precedence:** Operators bind from loosest to tightest: `..`, `||`, `&&`, comparisons (`== != < <= > >=`), `+ -`, `* / %`, unary `- !`, then calls and indexing. [Binary operation](spec/operations.md#binary-operation)
- **Postfix and primary:** The smallest expressions are identifiers, literals, array literals, and parentheses, followed by any number of calls `f()` and indexes `[i]`. [Primary](spec/operations.md#primary), [Postfix](spec/operations.md#postfix)
- **Array literal:** `[1, 2, 3]` creates an array value with at least one element and an optional trailing comma. [Array literal](spec/operations.md#array-literal)

## Types

- **Type:** A type is `int`, `bool`, `str`, or a fixed-size array `[Type, N]`. [Type](spec/types.md#type)

## Tokens

- **Skipped text:** Whitespace, `//` line comments, and `/* */` block comments are ignored. [Skipped text](spec/lexer.md#skipped-text)
- **Keywords:** Reserved words (`let`, `mut`, `fn`, `int`, `bool`, `str`, `true`, `false`, `if`, `else`, `while`, `do`, `loop`, `for`, `in`, `return`, `break`, `continue`, `const`, `static`) cannot be used as identifiers. [Keywords](spec/lexer.md#keywords)
- **Names and integers:** An identifier starts with a letter or `_` followed by letters, digits, or `_`; an integer is a sequence of digits. [Names and integers](spec/lexer.md#names-and-integers)
- **Operators:** One- or two-character operator and punctuation tokens such as `+`, `==`, `&&`, `->`, and `..`. [Operators](spec/lexer.md#operators)
- **Strings:** Text inside double quotes on one line, supporting backslash escapes. [Strings](spec/lexer.md#strings)
