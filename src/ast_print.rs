use std::fmt::Write;

use crate::ast::{
    BinOp, Block, Expr, ExprKind, Function, ItemKind, Let, Literal, Mut, Parameter, Stmt, StmtKind,
    Type, TypeKind, UnOp,
};

/// Prints a parsed file's AST to stdout as an indented box-drawing tree.
pub fn print_ast(items: &[ItemKind]) {
    print!("{}", _format_ast(items));
}

/// Formats a parsed file's AST as a box-drawing tree string.
fn _format_ast(items: &[ItemKind]) -> String {
    let mut out = String::from("Program\n");
    for (i, item) in items.iter().enumerate() {
        _write_item(&mut out, item, "", i + 1 == items.len());
    }
    out
}

/// Returns the box-drawing branch connector and the indentation prefix for child nodes.
fn _branch(prefix: &str, is_last: bool) -> (&'static str, String) {
    let connector = if is_last { "└── " } else { "├── " };
    let child_prefix = format!("{prefix}{}", if is_last { "    " } else { "│   " });
    (connector, child_prefix)
}

/// Appends a formatted top-level or nested item (`fn`, `let`, `const`, `static`) to `out`.
fn _write_item(out: &mut String, item: &ItemKind, prefix: &str, is_last: bool) {
    match item {
        ItemKind::Function(func) => _write_function(out, func, prefix, is_last),
        ItemKind::Let(binding) => _write_binding(out, "let", binding, prefix, is_last),
        ItemKind::Const(binding) => _write_binding(out, "const", binding, prefix, is_last),
        ItemKind::Static(binding) => _write_binding(out, "static", binding, prefix, is_last),
    }
}

/// Appends a formatted function signature and its body block to `out`.
fn _write_function(out: &mut String, func: &Function, prefix: &str, is_last: bool) {
    let (conn, child_prefix) = _branch(prefix, is_last);
    let params = _format_params(&func.parameters);
    let ret = match &func.return_type {
        Some(ty) => format!(" -> {}", _format_type(ty)),
        None => String::new(),
    };
    let _ = writeln!(out, "{prefix}{conn}fn {}({params}){ret}", func.name);
    _write_block_children(out, &func.body, &child_prefix);
}

/// Appends a formatted `let`/`const`/`static` binding and its initializer expression to `out`.
fn _write_binding(
    out: &mut String,
    keyword: &str,
    binding: &Let,
    prefix: &str,
    is_last: bool,
) {
    let (conn, child_prefix) = _branch(prefix, is_last);
    let mut_kw = match binding.mutability {
        Mut::Mut => "mut ",
        Mut::Not => "",
    };
    let _ = writeln!(
        out,
        "{prefix}{conn}{keyword} {mut_kw}{}: {}",
        binding.name,
        _format_type(&binding.tpe)
    );
    _write_expr(out, &binding.value, &child_prefix, true);
}

/// Appends all statements and the optional tail expression of a block to `out`.
fn _write_block_children(out: &mut String, block: &Block, prefix: &str) {
    let has_tail = block.tail.is_some();
    for (i, stmt) in block.stmts.iter().enumerate() {
        let is_last = !has_tail && i + 1 == block.stmts.len();
        _write_stmt(out, stmt, prefix, is_last);
    }
    if let Some(tail) = &block.tail {
        let (conn, child_prefix) = _branch(prefix, true);
        let _ = writeln!(out, "{prefix}{conn}Tail");
        _write_expr(out, tail, &child_prefix, true);
    }
}

/// Appends a single statement node and its children to `out`.
fn _write_stmt(out: &mut String, stmt: &Stmt, prefix: &str, is_last: bool) {
    let (conn, child_prefix) = _branch(prefix, is_last);
    match &stmt.kind {
        StmtKind::Declaration(binding) => {
            _write_binding(out, "let", binding, prefix, is_last);
        }
        StmtKind::While(cond, body) => {
            let _ = writeln!(out, "{prefix}{conn}While");
            _write_expr(out, cond, &child_prefix, false);
            _write_expr(out, body, &child_prefix, true);
        }
        StmtKind::Loop(body) => {
            let _ = writeln!(out, "{prefix}{conn}Loop");
            _write_expr(out, body, &child_prefix, true);
        }
        StmtKind::DoWhile(body, cond) => {
            let _ = writeln!(out, "{prefix}{conn}DoWhile");
            _write_expr(out, body, &child_prefix, false);
            _write_expr(out, cond, &child_prefix, true);
        }
        StmtKind::For(var, _span, iter, body) => {
            let _ = writeln!(out, "{prefix}{conn}For {var}");
            _write_expr(out, iter, &child_prefix, false);
            _write_expr(out, body, &child_prefix, true);
        }
        StmtKind::Break => {
            let _ = writeln!(out, "{prefix}{conn}Break");
        }
        StmtKind::Continue => {
            let _ = writeln!(out, "{prefix}{conn}Continue");
        }
        StmtKind::Semi(expr) => {
            let _ = writeln!(out, "{prefix}{conn}Semi");
            _write_expr(out, expr, &child_prefix, true);
        }
        StmtKind::Expr(expr) => {
            let _ = writeln!(out, "{prefix}{conn}Expr");
            _write_expr(out, expr, &child_prefix, true);
        }
        StmtKind::Empty => {
            let _ = writeln!(out, "{prefix}{conn}Empty (;)");
        }
        StmtKind::Item(item) => _write_item(out, item, prefix, is_last),
        StmtKind::Assign(targets, values) => {
            let _ = writeln!(out, "{prefix}{conn}Assign");
            _write_expr_group(out, "Targets", targets, &child_prefix, false);
            _write_expr_group(out, "Values", values, &child_prefix, true);
        }
    }
}

/// Appends a labeled group of expressions (used for multi-assignment targets and values) to `out`.
fn _write_expr_group(
    out: &mut String,
    label: &str,
    exprs: &[Expr],
    prefix: &str,
    is_last: bool,
) {
    let (conn, child_prefix) = _branch(prefix, is_last);
    let _ = writeln!(out, "{prefix}{conn}{label}");
    for (i, expr) in exprs.iter().enumerate() {
        _write_expr(out, expr, &child_prefix, i + 1 == exprs.len());
    }
}

/// Appends a single expression node and its subexpressions to `out`.
fn _write_expr(out: &mut String, expr: &Expr, prefix: &str, is_last: bool) {
    let (conn, child_prefix) = _branch(prefix, is_last);
    match &expr.kind {
        ExprKind::Lit(lit) => {
            let _ = writeln!(out, "{prefix}{conn}{}", _format_literal(lit));
        }
        ExprKind::Ident(name) => {
            let _ = writeln!(out, "{prefix}{conn}Ident({name})");
        }
        ExprKind::Array(elems) => {
            let _ = writeln!(out, "{prefix}{conn}Array");
            for (i, elem) in elems.iter().enumerate() {
                _write_expr(out, elem, &child_prefix, i + 1 == elems.len());
            }
        }
        ExprKind::Call(callee, args) => {
            let _ = writeln!(out, "{prefix}{conn}Call");
            _write_expr(out, callee, &child_prefix, args.is_empty());
            for (i, arg) in args.iter().enumerate() {
                _write_expr(out, arg, &child_prefix, i + 1 == args.len());
            }
        }
        ExprKind::Index(array, index) => {
            let _ = writeln!(out, "{prefix}{conn}Index");
            _write_expr(out, array, &child_prefix, false);
            _write_expr(out, index, &child_prefix, true);
        }
        ExprKind::Unary(op, operand) => {
            let _ = writeln!(out, "{prefix}{conn}Unary({})", _format_unop(op));
            _write_expr(out, operand, &child_prefix, true);
        }
        ExprKind::Binary(left, op, right) => {
            let _ = writeln!(out, "{prefix}{conn}Binary({})", _format_binop(op));
            _write_expr(out, left, &child_prefix, false);
            _write_expr(out, right, &child_prefix, true);
        }
        ExprKind::Range(start, end) => {
            let _ = writeln!(out, "{prefix}{conn}Range(..)");
            _write_expr(out, start, &child_prefix, false);
            _write_expr(out, end, &child_prefix, true);
        }
        ExprKind::Return(value) => {
            let _ = writeln!(out, "{prefix}{conn}Return");
            if let Some(expr) = value {
                _write_expr(out, expr, &child_prefix, true);
            }
        }
        ExprKind::If(cond, then_branch, else_branch) => {
            let _ = writeln!(out, "{prefix}{conn}If");
            _write_expr(out, cond, &child_prefix, false);
            _write_expr(out, then_branch, &child_prefix, else_branch.is_none());
            if let Some(else_expr) = else_branch {
                _write_expr(out, else_expr, &child_prefix, true);
            }
        }
        ExprKind::Block(block) => {
            let _ = writeln!(out, "{prefix}{conn}Block");
            _write_block_children(out, block, &child_prefix);
        }
    }
}

/// Formats a function parameter list as `name: type, ...`.
fn _format_params(params: &[Parameter]) -> String {
    params
        .iter()
        .map(|p| format!("{}: {}", p.name, _format_type(&p.return_type)))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Formats an AST [`Type`] into its UPL source representation.
fn _format_type(ty: &Type) -> String {
    match &ty.kind {
        TypeKind::Int32 => "int".to_string(),
        TypeKind::Bool => "bool".to_string(),
        TypeKind::Str => "str".to_string(),
        TypeKind::Array(elem, size) => format!("[{}, {size}]", _format_type(elem)),
    }
}

/// Formats a [`Literal`] for AST tree display.
fn _format_literal(lit: &Literal) -> String {
    match lit {
        Literal::Int(digits) => format!("Int({digits})"),
        Literal::Bool(value) => format!("Bool({value})"),
        Literal::Str(text) => format!("Str({text:?})"),
    }
}

/// Returns the source symbol string for a binary operator.
fn _format_binop(op: &BinOp) -> &'static str {
    match op {
        BinOp::Or => "||",
        BinOp::And => "&&",
        BinOp::Eq => "==",
        BinOp::Ne => "!=",
        BinOp::Lt => "<",
        BinOp::Le => "<=",
        BinOp::Gt => ">",
        BinOp::Ge => ">=",
        BinOp::Add => "+",
        BinOp::Sub => "-",
        BinOp::Mul => "*",
        BinOp::Div => "/",
        BinOp::Rem => "%",
    }
}

/// Returns the source symbol string for a unary operator.
fn _format_unop(op: &UnOp) -> &'static str {
    match op {
        UnOp::Neg => "-",
        UnOp::Not => "!",
    }
}
