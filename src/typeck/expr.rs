use lrpar::Span;

use crate::ast::{BinOp, Expr, ExprKind, Literal, UnOp};
use crate::symbol::{Builtin, Res, SymbolKind};

use super::{Expect, Ty, TypeChecker, TypeError};

impl<'a> TypeChecker<'a> {
    // ---- Pass 2: check expressions ----

    /// Infers or checks the type of an expression under expected-type context `expect`.
    pub(super) fn check_expr(&mut self, expr: &Expr, expect: Expect<'_>) -> Ty {
        match &expr.kind {
            ExprKind::Lit(Literal::Int(raw)) => {
                if raw.parse::<i32>().is_err() {
                    self.error(expr.span, format!("integer literal '{raw}' out of range for 'int'"));
                    return Ty::Err;
                }
                Ty::Int
            }
            ExprKind::Lit(Literal::Bool(_)) => Ty::Bool,
            ExprKind::Lit(Literal::Str(_)) => Ty::Str,
            ExprKind::Ident(name) => match self.resolver.results.get(&expr.span).copied() {
                Some(Res::Symbol(id)) => match self.resolver.symbols[id].kind {
                    SymbolKind::Local
                    | SymbolKind::Param
                    | SymbolKind::Const
                    | SymbolKind::Static
                    | SymbolKind::TopLevelLet => self.sym_types.get(&id).cloned().unwrap_or(Ty::Err),
                    SymbolKind::Fn => { self.error(expr.span, format!("'{name}' is not a value")); Ty::Err }
                },
                Some(Res::Builtin(_)) => { self.error(expr.span, "built-in function must be called"); Ty::Err }
                Some(Res::Err) | None => Ty::Err,
            },
            ExprKind::Unary(UnOp::Neg, operand) => {
                if let ExprKind::Lit(Literal::Int(raw)) = &operand.kind {
                    return if format!("-{raw}").parse::<i32>().is_ok() { Ty::Int } else {
                        self.error(expr.span, format!("integer literal '-{raw}' out of range for 'int'"));
                        Ty::Err
                    };
                }
                if self.expect_expr(operand, &Ty::Int, "unary '-'") == Ty::Err { Ty::Err } else { Ty::Int }
            }
            ExprKind::Unary(UnOp::Not, operand) => {
                if self.expect_expr(operand, &Ty::Bool, "unary '!'") == Ty::Err { Ty::Err } else { Ty::Bool }
            }
            ExprKind::Binary(l, op, r) => match op {
                BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Rem =>
                    self.check_pair(l, r, &Ty::Int, Ty::Int, "arithmetic operator"),
                BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge =>
                    self.check_pair(l, r, &Ty::Int, Ty::Bool, "comparison"),
                BinOp::And | BinOp::Or =>
                    self.check_pair(l, r, &Ty::Bool, Ty::Bool, "logical operator"),
                BinOp::Eq | BinOp::Ne => {
                    let lt = self.check_expr(l, Expect::AnyValue);
                    let r_expect = if lt == Ty::Never { Expect::AnyValue } else { Expect::Type(&lt) };
                    let rt = self.check_expr(r, r_expect);
                    if lt == Ty::Err || rt == Ty::Err { return Ty::Err; }
                    let ok_lhs = matches!(lt, Ty::Int | Ty::Bool | Ty::Str | Ty::Never);
                    let ok_rhs = matches!(rt, Ty::Int | Ty::Bool | Ty::Str | Ty::Never);
                    if !ok_lhs || !ok_rhs || !Self::types_match(&lt, &rt) {
                        self.error(expr.span, format!("cannot compare '{}' and '{}'", self.format_ty(&lt), self.format_ty(&rt)));
                        return Ty::Err;
                    }
                    Ty::Bool
                }
            },
            ExprKind::Range(s, e) => self.check_pair(s, e, &Ty::Int, Ty::Range, "range bound"),
            ExprKind::Return(opt) => {
                let Some(ret) = self.current_ret.clone() else {
                    self.error(expr.span, "'return' outside of a function");
                    if let Some(e) = opt { self.check_expr(e, Expect::AnyValue); }
                    return Ty::Never;
                };
                match opt {
                    None if ret != Ty::Void && ret != Ty::Err => {
                        self.error(expr.span, format!("missing return value: expected '{}'", self.format_ty(&ret)));
                    }
                    Some(e) => { self.expect_expr(e, &ret, "return value"); }
                    _ => {}
                }
                Ty::Never
            }
            ExprKind::Block(b) => self.check_block(b, expect),
            ExprKind::If(cond, then_b, else_opt) => {
                self.expect_expr(cond, &Ty::Bool, "'if' condition");
                match else_opt {
                    Some(else_b) => {
                        let t = self.check_expr(then_b, expect);
                        let e = self.check_expr(else_b, expect);
                        self.unify(t, e, expr.span)
                    }
                    None if matches!(expect, Expect::Stmt) => { self.check_expr(then_b, Expect::Stmt); Ty::Void }
                    None => {
                        if self.expect_expr(then_b, &Ty::Bool, "'if' without 'else' as value") == Ty::Err {
                            Ty::Err
                        } else {
                            Ty::Bool
                        }
                    }
                }
            }
            ExprKind::Call(callee, args) => self.check_call(callee, args, expr.span),
            ExprKind::Index(arr, idx) => {
                let arr_ty = self.check_expr(arr, Expect::AnyValue);
                self.index_elem_ty(arr_ty, idx, expr.span)
            }
            ExprKind::Array(elems) => {
                let len = elems.len() as u64;
                let mut elem_ty = match expect {
                    Expect::Type(Ty::Array(exp, _)) => (**exp).clone(),
                    _ => Ty::Never,
                };
                for e in elems {
                    match &elem_ty {
                        Ty::Err => { self.check_expr(e, Expect::AnyValue); }
                        Ty::Never => { elem_ty = self.check_expr(e, Expect::AnyValue); }
                        expected => {
                            let expected = expected.clone();
                            self.expect_expr(e, &expected, "array element");
                        }
                    }
                }
                if elem_ty == Ty::Err { Ty::Err } else { Ty::Array(Box::new(elem_ty), len) }
            }
        }
    }

    /// Checks a built-in `print(...)` or free/nested function call.
    fn check_call(&mut self, callee: &Expr, args: &[Expr], call_span: Span) -> Ty {
        if let ExprKind::Ident(name) = &callee.kind {
            return match self.resolver.results.get(&callee.span).copied() {
                Some(Res::Builtin(Builtin::Print)) => {
                    if args.len() != 1 {
                        self.error(callee.span, format!("'print' expects 1 argument, found {}", args.len()));
                        self.check_args_any(args);
                    } else {
                        let ty = self.check_expr(&args[0], Expect::AnyValue);
                        if !matches!(ty, Ty::Int | Ty::Bool | Ty::Str | Ty::Err) {
                            self.error(args[0].span, format!("cannot print value of type '{}'", self.format_ty(&ty)));
                        }
                    }
                    Ty::Void
                }
                Some(Res::Symbol(id)) if self.resolver.symbols[id].kind == SymbolKind::Fn => {
                    let Some(sig) = self.fn_sigs.get(&id).cloned() else { return Ty::Err };
                    self.check_call_args(name, &sig.params, args, callee.span);
                    sig.ret
                }
                Some(Res::Err) | None => self.check_args_any(args),
                Some(_) => { self.error(callee.span, format!("'{name}' is not a function")); self.check_args_any(args) }
            };
        }

        self.check_expr(callee, Expect::AnyValue);
        self.error(call_span, "expression is not callable");
        self.check_args_any(args)
    }

    /// Checks argument count and each argument's type against a function's parameter types.
    fn check_call_args(&mut self, callee: &str, params: &[Ty], args: &[Expr], span: Span) {
        if args.len() != params.len() {
            self.error(span, format!("'{callee}' expects {} argument(s), found {}", params.len(), args.len()));
        }
        for (i, arg) in args.iter().enumerate() {
            match params.get(i) {
                Some(exp) => { self.expect_expr(arg, exp, &format!("argument {} to '{callee}'", i + 1)); }
                None => { self.check_expr(arg, Expect::AnyValue); }
            }
        }
    }

    /// Type-checks call arguments without expected types after a bad callee, returning `Ty::Err`.
    fn check_args_any(&mut self, args: &[Expr]) -> Ty {
        for a in args {
            self.check_expr(a, Expect::AnyValue);
        }
        Ty::Err
    }

    /// Checks an array index expression against `Ty::Int` and returns the array's element type.
    pub(super) fn index_elem_ty(&mut self, arr_ty: Ty, idx: &Expr, span: Span) -> Ty {
        self.expect_expr(idx, &Ty::Int, "array index");
        match arr_ty {
            Ty::Array(elem, _) => *elem,
            Ty::Err => Ty::Err,
            other => {
                self.error(span, format!("cannot index into '{}'", self.format_ty(&other)));
                Ty::Err
            }
        }
    }

    // ---- Core helpers ----

    /// Checks `expr` against `expected`; records a mismatch error at `expr.span` and returns `Ty::Err` on failure.
    pub(super) fn expect_expr(&mut self, expr: &Expr, expected: &Ty, ctx: &str) -> Ty {
        let found = self.check_expr(expr, Expect::Type(expected));
        if !Self::types_match(&found, expected) {
            self.error(
                expr.span,
                format!("{ctx}: expected '{}', found '{}'", self.format_ty(expected), self.format_ty(&found)),
            );
            return Ty::Err;
        }
        found
    }

    /// Checks two operands against `op_ty` and yields `out_ty` (or `Ty::Err` if either failed).
    fn check_pair(&mut self, l: &Expr, r: &Expr, op_ty: &Ty, out_ty: Ty, ctx: &str) -> Ty {
        let lt = self.expect_expr(l, op_ty, ctx);
        let rt = self.expect_expr(r, op_ty, ctx);
        if lt == Ty::Err || rt == Ty::Err { Ty::Err } else { out_ty }
    }

    /// Unifies two branch types (`if`/`else`), propagating `Ty::Err` and letting `Ty::Never` coerce.
    fn unify(&mut self, a: Ty, b: Ty, span: Span) -> Ty {
        match (&a, &b) {
            (Ty::Err, _) | (_, Ty::Err) => Ty::Err,
            (Ty::Never, _) => b,
            (_, Ty::Never) => a,
            _ if Self::types_match(&a, &b) => a,
            _ => {
                self.error(span, format!("incompatible branch types: '{}' and '{}'", self.format_ty(&a), self.format_ty(&b)));
                Ty::Err
            }
        }
    }

    /// Returns `true` if `a` and `b` are equal or compatible via `Ty::Err` / `Ty::Never`.
    pub(super) fn types_match(a: &Ty, b: &Ty) -> bool {
        if a == b || matches!(a, Ty::Err | Ty::Never) || matches!(b, Ty::Err | Ty::Never) {
            return true;
        }
        matches!((a, b), (Ty::Array(ae, al), Ty::Array(be, bl)) if al == bl && Self::types_match(ae, be))
    }

    /// Formats a `Ty` for use in diagnostic messages.
    fn format_ty(&self, ty: &Ty) -> String {
        ty.display_name()
    }

    /// Appends a [`TypeError`] at `span` to `self.errors`.
    pub(super) fn error(&mut self, span: Span, msg: impl Into<String>) {
        self.errors.push(TypeError { span, message: msg.into() });
    }
}
