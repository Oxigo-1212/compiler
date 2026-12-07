use std::fmt::Write;

use crate::ast::{
    BinOp, Block, Expr, ExprKind, Field, FieldInit, Function, Impl, ItemKind, Let, Literal, Mut,
    Parameter, Path, SelfParam, Stmt, StmtKind, Struct, Type, TypeKind, UnOp, Vis, Visibility,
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

fn _branch(prefix: &str, is_last: bool) -> (&'static str, String) {
    let connector = if is_last { "└── " } else { "├── " };
    let child_prefix = format!("{prefix}{}", if is_last { "    " } else { "│   " });
    (connector, child_prefix)
}

fn _write_item(out: &mut String, item: &ItemKind, prefix: &str, is_last: bool) {
    let (conn, _) = _branch(prefix, is_last);
    match item {
        ItemKind::Function(v) => _write_function(out, v, prefix, is_last),
        ItemKind::Struct(v) => _write_struct(out, v, prefix, is_last),
        ItemKind::Impl(imp) => _write_impl(out, imp, prefix, is_last),
        ItemKind::Use(path, alias) => {
            let _ = writeln!(out, "{prefix}{conn}use {}", _format_import(path, alias));
        }
        ItemKind::Export(path, alias) => {
            let _ = writeln!(out, "{prefix}{conn}export {}", _format_import(path, alias));
        }
        ItemKind::Mod(v) => {
            let _ = writeln!(out, "{prefix}{conn}{}mod {}", _vis_prefix(&v.vis), v.node);
        }
        ItemKind::Let(binding) => {
            _write_binding(out, "let", &Visibility::Private, binding, prefix, is_last)
        }
        ItemKind::Const(v) => _write_binding(out, "const", &v.vis, &v.node, prefix, is_last),
        ItemKind::Static(v) => _write_binding(out, "static", &v.vis, &v.node, prefix, is_last),
    }
}

fn _write_function(out: &mut String, vis_fn: &Vis<Function>, prefix: &str, is_last: bool) {
    let (conn, child_prefix) = _branch(prefix, is_last);
    let func = &vis_fn.node;
    let params = _format_params(&func.self_param, &func.parameters);
    let ret = match &func.return_type {
        Some(ty) => format!(" -> {}", _format_type(ty)),
        None => String::new(),
    };
    let _ = writeln!(
        out,
        "{prefix}{conn}{}fn {}({params}){ret}",
        _vis_prefix(&vis_fn.vis),
        func.name
    );
    _write_block_children(out, &func.body, &child_prefix);
}

fn _write_struct(out: &mut String, vis_struct: &Vis<Struct>, prefix: &str, is_last: bool) {
    let (conn, child_prefix) = _branch(prefix, is_last);
    let s = &vis_struct.node;
    let _ = writeln!(
        out,
        "{prefix}{conn}{}struct {}",
        _vis_prefix(&vis_struct.vis),
        s.id
    );
    for (i, field) in s.field.iter().enumerate() {
        _write_field(out, field, &child_prefix, i + 1 == s.field.len());
    }
}

fn _write_field(out: &mut String, vis_field: &Vis<Field>, prefix: &str, is_last: bool) {
    let (conn, _) = _branch(prefix, is_last);
    let f = &vis_field.node;
    let _ = writeln!(
        out,
        "{prefix}{conn}{}{}: {}",
        _vis_prefix(&vis_field.vis),
        f.id,
        _format_type(&f.field_type)
    );
}

fn _write_impl(out: &mut String, imp: &Impl, prefix: &str, is_last: bool) {
    let (conn, child_prefix) = _branch(prefix, is_last);
    let _ = writeln!(out, "{prefix}{conn}impl {}", imp.id);
    for (i, method) in imp.methods.iter().enumerate() {
        _write_function(out, method, &child_prefix, i + 1 == imp.methods.len());
    }
}

fn _write_binding(
    out: &mut String,
    keyword: &str,
    vis: &Visibility,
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
        "{prefix}{conn}{}{keyword} {mut_kw}{}: {}",
        _vis_prefix(vis),
        binding.name,
        _format_type(&binding.tpe)
    );
    _write_expr(out, &binding.value, &child_prefix, true);
}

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

fn _write_stmt(out: &mut String, stmt: &Stmt, prefix: &str, is_last: bool) {
    let (conn, child_prefix) = _branch(prefix, is_last);
    match &stmt.kind {
        StmtKind::Declaration(binding) => {
            _write_binding(out, "let", &Visibility::Private, binding, prefix, is_last);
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

fn _write_expr(out: &mut String, expr: &Expr, prefix: &str, is_last: bool) {
    let (conn, child_prefix) = _branch(prefix, is_last);
    match &expr.kind {
        ExprKind::Lit(lit) => {
            let _ = writeln!(out, "{prefix}{conn}{}", _format_literal(lit));
        }
        ExprKind::SelfValue(_span) => {
            let _ = writeln!(out, "{prefix}{conn}Self");
        }
        ExprKind::Path(path) => {
            let _ = writeln!(out, "{prefix}{conn}Path({})", _format_path(path));
        }
        ExprKind::FieldInits(inits) => {
            let _ = writeln!(out, "{prefix}{conn}FieldInits");
            for (i, init) in inits.iter().enumerate() {
                _write_field_init(out, init, &child_prefix, i + 1 == inits.len());
            }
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
        ExprKind::Field(object, field) => {
            let _ = writeln!(out, "{prefix}{conn}Field(.{field})");
            _write_expr(out, object, &child_prefix, true);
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

fn _write_field_init(out: &mut String, init: &FieldInit, prefix: &str, is_last: bool) {
    let (conn, child_prefix) = _branch(prefix, is_last);
    let _ = writeln!(out, "{prefix}{conn}{}:", init.name);
    _write_expr(out, &init.value, &child_prefix, true);
}

fn _vis_prefix(vis: &Visibility) -> &'static str {
    match vis {
        Visibility::Pub => "pub ",
        Visibility::Private => "",
    }
}

fn _format_path(path: &Path) -> String {
    path.segments.join("::")
}

fn _format_import(path: &Path, alias: &Option<String>) -> String {
    match alias {
        Some(name) => format!("{} as {name}", _format_path(path)),
        None => _format_path(path),
    }
}

fn _format_params(self_param: &SelfParam, params: &[Parameter]) -> String {
    let mut parts = Vec::new();
    if let SelfParam::Value(_) = self_param {
        parts.push("self".to_string());
    }
    for p in params {
        parts.push(format!("{}: {}", p.name, _format_type(&p.return_type)));
    }
    parts.join(", ")
}

fn _format_type(ty: &Type) -> String {
    match &ty.kind {
        TypeKind::Int32 => "int".to_string(),
        TypeKind::Bool => "bool".to_string(),
        TypeKind::Str => "str".to_string(),
        TypeKind::Void => "void".to_string(),
        TypeKind::Name(path) => _format_path(path),
        TypeKind::Array(elem, size) => format!("[{}, {size}]", _format_type(elem)),
    }
}

fn _format_literal(lit: &Literal) -> String {
    match lit {
        Literal::Int(digits) => format!("Int({digits})"),
        Literal::Bool(value) => format!("Bool({value})"),
        Literal::Str(text) => format!("Str({text:?})"),
    }
}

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

fn _format_unop(op: &UnOp) -> &'static str {
    match op {
        UnOp::Neg => "-",
        UnOp::Not => "!",
    }
}
