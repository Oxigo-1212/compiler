use crate::ast::{Block, Expr, ExprKind, Function, ItemKind, Let, Mut, Stmt, StmtKind, Type, TypeKind};
use crate::symbol::{Res, SymbolKind};

use super::{Expect, FnSig, Ty, TypeChecker};

impl<'a> TypeChecker<'a> {
    // ---- Pass 1: collect signatures and item types ----

    /// Pass 1: registers function signatures and top-level variable types.
    pub(super) fn collect_items(&mut self, items: &[ItemKind]) {
        for item in items {
            match item {
                ItemKind::Function(func) => {
                    if let Some(&id) = self.resolver.symbol_by_span.get(&func.span) {
                        let sig = self.build_fn_sig(func);
                        self.fn_sigs.insert(id, sig);
                    }
                }
                ItemKind::Const(l) => self.collect_global(l, false),
                ItemKind::Static(l) => self.collect_global(l, matches!(l.mutability, Mut::Mut)),
                ItemKind::Let(l) => self.collect_global(l, matches!(l.mutability, Mut::Mut)),
            }
        }
    }

    /// Records a top-level `let`/`const`/`static` variable's type and mutability.
    fn collect_global(&mut self, l: &Let, is_mut: bool) {
        if let Some(&id) = self.resolver.symbol_by_span.get(&l.span) {
            let ty = self.lower_type(&l.tpe);
            self.sym_types.insert(id, ty);
            self.sym_mut.insert(id, is_mut);
        }
    }

    /// Lowers a function header into an internal `FnSig`.
    fn build_fn_sig(&mut self, func: &Function) -> FnSig {
        let params = func.parameters.iter().map(|p| self.lower_type(&p.return_type)).collect();
        let ret = func.return_type.as_ref().map_or(Ty::Void, |t| self.lower_type(t));
        FnSig { params, ret }
    }

    /// Converts a syntax-level AST `Type` into an internal `Ty`, checking array sizes.
    fn lower_type(&mut self, ty: &Type) -> Ty {
        match &ty.kind {
            TypeKind::Int32 => Ty::Int,
            TypeKind::Bool => Ty::Bool,
            TypeKind::Str => Ty::Str,
            TypeKind::Array(elem, raw_size) => {
                let elem_ty = self.lower_type(elem);
                match raw_size.parse::<u64>() {
                    Ok(0) => { self.error(ty.span, "array size must be greater than 0"); Ty::Err }
                    Ok(n) if elem_ty != Ty::Err => Ty::Array(Box::new(elem_ty), n),
                    Ok(_) => Ty::Err,
                    Err(_) => { self.error(ty.span, format!("array size '{raw_size}' out of range")); Ty::Err }
                }
            }
        }
    }

    // ---- Pass 2: check items, functions, blocks, and statements ----

    /// Pass 2: checks the body or initializer of a top-level (or nested) item.
    pub(super) fn check_item(&mut self, item: &ItemKind) {
        match item {
            ItemKind::Function(func) => {
                if let Some(sig) = self.resolver.symbol_by_span.get(&func.span).and_then(|id| self.fn_sigs.get(id)).cloned() {
                    self.check_function(func, sig);
                }
            }
            ItemKind::Const(l) | ItemKind::Static(l) | ItemKind::Let(l) => self.check_global(l),
        }
    }

    /// Type-checks a top-level `let`/`const`/`static` initializer against its declared type.
    fn check_global(&mut self, l: &Let) {
        if let Some(&id) = self.resolver.symbol_by_span.get(&l.span) {
            let expected = self.sym_types.get(&id).cloned().unwrap_or(Ty::Err);
            self.expect_expr(&l.value, &expected, &format!("initializer of '{}'", l.name));
        }
    }

    /// Type-checks a function body against its declared parameters and return type.
    fn check_function(&mut self, func: &Function, sig: FnSig) {
        let prev_ret = self.current_ret.replace(sig.ret.clone());
        let prev_loop = std::mem::replace(&mut self.loop_depth, 0);

        for (p, ty) in func.parameters.iter().zip(sig.params.iter()) {
            if let Some(&id) = self.resolver.symbol_by_span.get(&p.span) {
                self.sym_types.insert(id, ty.clone());
                self.sym_mut.insert(id, false);
            }
        }

        let body_expect = if sig.ret == Ty::Void { Expect::Stmt } else { Expect::Type(&sig.ret) };
        let body_ty = self.check_block(&func.body, body_expect);
        if sig.ret != Ty::Void && !Self::types_match(&body_ty, &sig.ret) {
            self.error(func.span, format!("function '{}' returns '{}', expected '{}'", func.name, body_ty.display_name(), sig.ret.display_name()));
        }

        self.current_ret = prev_ret;
        self.loop_depth = prev_loop;
    }

    /// Checks statements in `block` (hoisting nested `fn` signatures first) and returns its tail type.
    pub(super) fn check_block(&mut self, block: &Block, expect: Expect<'_>) -> Ty {
        for stmt in &block.stmts {
            if let StmtKind::Item(ItemKind::Function(func)) = &stmt.kind {
                if let Some(&id) = self.resolver.symbol_by_span.get(&func.span) {
                    let sig = self.build_fn_sig(func);
                    self.fn_sigs.insert(id, sig);
                }
            }
        }
        let mut diverges = false;
        for stmt in &block.stmts {
            diverges |= self.check_stmt(stmt);
        }
        if let Some(tail) = &block.tail {
            self.check_expr(tail, expect)
        } else if diverges {
            Ty::Never
        } else {
            Ty::Void
        }
    }

    /// Returns `true` if the statement always diverges (e.g. `return;`).
    fn check_stmt(&mut self, stmt: &Stmt) -> bool {
        match &stmt.kind {
            StmtKind::Declaration(l) => {
                let declared = self.lower_type(&l.tpe);
                let val_ty = self.expect_expr(&l.value, &declared, &format!("let '{}'", l.name));
                if let Some(&id) = self.resolver.symbol_by_span.get(&l.span) {
                    self.sym_types.insert(id, declared);
                    self.sym_mut.insert(id, matches!(l.mutability, Mut::Mut));
                }
                val_ty == Ty::Never
            }
            StmtKind::Assign(targets, values) => {
                if targets.len() != values.len() {
                    self.error(stmt.span, format!("assignment count mismatch: {} target(s), {} value(s)", targets.len(), values.len()));
                }
                let pairs = targets.len().min(values.len());
                for i in 0..pairs {
                    let target_ty = self.check_place(&targets[i]);
                    self.expect_expr(&values[i], &target_ty, "assignment");
                }
                for t in &targets[pairs..] { self.check_place(t); }
                for v in &values[pairs..] { self.check_expr(v, Expect::AnyValue); }
                false
            }
            StmtKind::While(cond, body) => {
                self.expect_expr(cond, &Ty::Bool, "'while' condition");
                self.loop_depth += 1;
                self.check_expr(body, Expect::Stmt);
                self.loop_depth -= 1;
                false
            }
            StmtKind::DoWhile(body, cond) => {
                self.loop_depth += 1;
                self.check_expr(body, Expect::Stmt);
                self.loop_depth -= 1;
                self.expect_expr(cond, &Ty::Bool, "'do ... while' condition");
                false
            }
            StmtKind::Loop(body) => {
                self.loop_depth += 1;
                self.check_expr(body, Expect::Stmt);
                self.loop_depth -= 1;
                false
            }
            StmtKind::For(_var, span, iter, body) => {
                self.expect_expr(iter, &Ty::Range, "'for' iterable");
                if let Some(&id) = self.resolver.symbol_by_span.get(span) {
                    self.sym_types.insert(id, Ty::Int);
                    self.sym_mut.insert(id, false);
                }
                self.loop_depth += 1;
                self.check_expr(body, Expect::Stmt);
                self.loop_depth -= 1;
                false
            }
            StmtKind::Break => { if self.loop_depth == 0 { self.error(stmt.span, "'break' outside of a loop"); } false }
            StmtKind::Continue => { if self.loop_depth == 0 { self.error(stmt.span, "'continue' outside of a loop"); } false }
            StmtKind::Semi(e) | StmtKind::Expr(e) => self.check_expr(e, Expect::Stmt) == Ty::Never,
            StmtKind::Item(item) => { self.check_item(item); false }
            StmtKind::Empty => false,
        }
    }

    /// Checks an assignment target (`x`, `arr[i]`), enforcing mutability and returning its type.
    fn check_place(&mut self, expr: &Expr) -> Ty {
        match &expr.kind {
            ExprKind::Ident(name) => match self.resolver.results.get(&expr.span).copied() {
                Some(Res::Symbol(id)) => match self.resolver.symbols[id].kind {
                    SymbolKind::Local | SymbolKind::Param => {
                        let ty = self.sym_types.get(&id).cloned().unwrap_or(Ty::Err);
                        if !self.sym_mut.get(&id).copied().unwrap_or(false) && ty != Ty::Err {
                            self.error(expr.span, format!("cannot assign to immutable variable '{name}'"));
                        }
                        ty
                    }
                    SymbolKind::Static | SymbolKind::TopLevelLet => {
                        let ty = self.sym_types.get(&id).cloned().unwrap_or(Ty::Err);
                        if !self.sym_mut.get(&id).copied().unwrap_or(false) && ty != Ty::Err {
                            self.error(expr.span, format!("cannot assign to immutable item '{name}'"));
                        }
                        ty
                    }
                    SymbolKind::Const | SymbolKind::Fn => {
                        self.error(expr.span, format!("'{name}' is not an assignable variable"));
                        Ty::Err
                    }
                },
                Some(Res::Builtin(_)) => { self.error(expr.span, "cannot assign to a built-in"); Ty::Err }
                Some(Res::Err) | None => Ty::Err,
            },
            ExprKind::Index(arr, idx) => {
                let arr_ty = self.check_place(arr);
                self.index_elem_ty(arr_ty, idx, expr.span)
            }
            _ => {
                self.error(expr.span, "invalid assignment target");
                self.check_expr(expr, Expect::AnyValue);
                Ty::Err
            }
        }
    }
}
