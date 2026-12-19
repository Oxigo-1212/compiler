use std::collections::HashMap;

use lrpar::Span;

use crate::ast::{BinOp, Block, Expr, ExprKind, Function, ItemKind, Let, Literal, Stmt, StmtKind, UnOp};
use crate::symbol::{Builtin, Res, SymbolId, SymbolKind};
use crate::typeck::Ty;

use super::{lookup_operand_ty, LabelId, Operand, Quad, TacFunction, TacGen, TacOp};

// ---- Per-function builder ----

/// Isolated per-function lowering state so lifting nested functions never
/// interleaves temporaries, labels, or loop targets with the enclosing function.
pub(super) struct FnBuilder {
    fn_name: String,
    pub(super) quads: Vec<Quad>,
    var_types: HashMap<String, Ty>,
    var_symbols: HashMap<String, SymbolId>,
    pub(super) temp_types: Vec<Ty>,
    local_names: HashMap<SymbolId, String>,
    next_var: usize,
    next_label: usize,
    loop_stack: Vec<(LabelId, LabelId)>, // (continue_label, break_label)
}

impl FnBuilder {
    /// Creates an empty per-function lowering state for `fn_name`.
    pub(super) fn new(fn_name: String) -> Self {
        Self {
            fn_name,
            quads: Vec::new(),
            var_types: HashMap::new(),
            var_symbols: HashMap::new(),
            temp_types: Vec::new(),
            local_names: HashMap::new(),
            next_var: 0,
            next_label: 0,
            loop_stack: Vec::new(),
        }
    }

    /// Appends a quadruple to this function's instruction stream.
    fn emit(&mut self, quad: Quad) { self.quads.push(quad); }

    /// Allocates a fresh temporary operand with type `ty` and records it in `temp_types`.
    fn new_temp(&mut self, ty: Ty) -> Operand {
        let id = self.temp_types.len();
        self.temp_types.push(ty);
        Operand::Temp(id)
    }

    /// Emits a unary quadruple into a newly allocated temporary of type `ty` and returns it.
    fn temp_unary(&mut self, op: TacOp, ty: Ty, src: Operand) -> Operand {
        let t = self.new_temp(ty);
        self.emit(Quad::unary(op, t.clone(), src));
        t
    }

    /// Emits a binary quadruple into a newly allocated temporary of type `ty` and returns it.
    fn temp_binary(&mut self, op: TacOp, ty: Ty, l: Operand, r: Operand) -> Operand {
        let t = self.new_temp(ty);
        self.emit(Quad::binary(op, t.clone(), l, r));
        t
    }

    /// Allocates a fresh function-local control-flow [`LabelId`].
    fn new_label(&mut self) -> LabelId {
        let id = self.next_label;
        self.next_label += 1;
        id
    }

    /// Assigns a scope-unique TAC name (`<name>_<n>`) for a local `SymbolId`
    /// and records its `Ty` and `SymbolId` in `var_types` / `var_symbols`.
    fn bind_local(&mut self, name: &str, sym_id: Option<SymbolId>, ty: Ty) -> String {
        let unique = format!("{name}_{}", self.next_var);
        self.next_var += 1;
        if let Some(id) = sym_id {
            self.local_names.insert(id, unique.clone());
            self.var_symbols.insert(unique.clone(), id);
        }
        self.var_types.insert(unique.clone(), ty);
        unique
    }
}

// ---- AST -> TAC lowering helpers ----

impl<'a> TacGen<'a> {
    /// Registers a module-level `const`/`static`/`let` under a unique `g_<name>_<id>` name.
    pub(super) fn register_global(&mut self, l: &Let) {
        if let Some(&id) = self.resolver.symbol_by_span.get(&l.span) {
            let unique = format!("g_{}_{id}", l.name);
            let ty = self.checker.sym_types.get(&id).cloned().unwrap_or(Ty::Err);
            self.global_names.insert(id, unique.clone());
            self.global_symbols.insert(unique.clone(), id);
            self.globals.push((unique, ty));
        }
    }

    /// Lowers a single module-level variable initializer into `init_quads`.
    pub(super) fn lower_global_init(&mut self, b: &mut FnBuilder, l: &Let) {
        let Some(name) = self.resolver.symbol_by_span.get(&l.span).and_then(|id| self.global_names.get(id)).cloned() else { return };
        if let Some(val) = self.gen_expr(b, &l.value, true) {
            b.emit(Quad::assign(Operand::Var(name), val));
        }
    }

    /// Lowers one function (top-level or nested): binds parameters, lowers the body,
    /// and emits a final `Return` for tail expressions or `void` functions.
    pub(super) fn lower_function(&mut self, func: &Function) -> TacFunction {
        let sym_id = self.resolver.symbol_by_span.get(&func.span).copied();
        let name = sym_id.and_then(|id| self.fn_names.get(&id)).cloned().unwrap_or_else(|| func.name.clone());
        let ret_ty = sym_id.and_then(|id| self.checker.fn_sigs.get(&id)).map_or(Ty::Void, |s| s.ret.clone());

        let mut b = FnBuilder::new(name.clone());
        let params = func.parameters.iter().map(|p| {
            let pid = self.resolver.symbol_by_span.get(&p.span).copied();
            let ty = pid.and_then(|id| self.checker.sym_types.get(&id)).cloned().unwrap_or(Ty::Err);
            (b.bind_local(&p.name, pid, ty.clone()), ty)
        }).collect();

        let need_value = ret_ty != Ty::Void;
        let tail = self.gen_block(&mut b, &func.body, need_value);
        if need_value {
            if let Some(v) = tail { b.emit(Quad::ret(Some(v))); }
        } else if !matches!(b.quads.last().map(|q| q.op), Some(TacOp::Return)) {
            b.emit(Quad::ret(None));
        }

        TacFunction {
            name,
            params,
            ret_ty,
            var_types: b.var_types,
            var_symbols: b.var_symbols,
            temp_types: b.temp_types,
            quads: b.quads,
        }
    }

    /// Pre-registers nested `fn` names in `block` (enabling forward/mutual calls),
    /// lowers all statements in order, then lowers the optional tail expression.
    fn gen_block(&mut self, b: &mut FnBuilder, block: &Block, need_value: bool) -> Option<Operand> {
        for stmt in &block.stmts {
            if let StmtKind::Item(ItemKind::Function(func)) = &stmt.kind {
                if let Some(&id) = self.resolver.symbol_by_span.get(&func.span) {
                    self.fn_names.insert(id, format!("{}${}_{id}", b.fn_name, func.name));
                }
            }
        }
        for stmt in &block.stmts { self.gen_stmt(b, stmt); }
        block.tail.as_deref().and_then(|t| self.gen_expr(b, t, need_value))
    }

    /// Shared pre-test lowering for `while` (`cond = Some`) and `loop` (`cond = None`),
    /// pushing `(continue_label, break_label)` onto `loop_stack`.
    fn gen_loop(&mut self, b: &mut FnBuilder, cond: Option<&Expr>, body: &Expr) {
        let (l_start, l_end) = (b.new_label(), b.new_label());
        b.loop_stack.push((l_start, l_end));
        b.emit(Quad::label(l_start));
        if let Some(c) = cond.and_then(|e| self.gen_expr(b, e, true)) {
            b.emit(Quad::if_jump(false, c, l_end));
        }
        self.gen_expr(b, body, false);
        b.emit(Quad::goto(l_start));
        b.emit(Quad::label(l_end));
        b.loop_stack.pop();
    }

    /// Lowers a statement (declarations, single/swap assignments, loops, jumps, nested fns).
    fn gen_stmt(&mut self, b: &mut FnBuilder, stmt: &Stmt) {
        match &stmt.kind {
            StmtKind::Declaration(l) => {
                let val = self.gen_expr(b, &l.value, true);
                let sym_id = self.resolver.symbol_by_span.get(&l.span).copied();
                let ty = sym_id.and_then(|id| self.checker.sym_types.get(&id)).cloned().unwrap_or(Ty::Err);
                let var = b.bind_local(&l.name, sym_id, ty);
                if let Some(v) = val { b.emit(Quad::assign(Operand::Var(var), v)); }
            }
            StmtKind::Assign(targets, values) => {
                if targets.len() == 1 {
                    if let (ExprKind::Ident(_), Some(val)) = (&targets[0].kind, self.gen_expr(b, &values[0], true)) {
                        if let Some(dest) = self.resolve_ident(b, targets[0].span) { b.emit(Quad::assign(dest, val)); }
                    }
                    return;
                }
                // Snapshot all RHS values into temps first so `a, b = b, a` swaps safely.
                let temps: Vec<_> = values.iter().map(|e| {
                    let v = self.gen_expr(b, e, true)?;
                    let t = b.new_temp(lookup_operand_ty(&v, &b.var_types, &b.temp_types, &self.globals));
                    b.emit(Quad::assign(t.clone(), v));
                    Some(t)
                }).collect();
                for (target, rhs) in targets.iter().zip(temps) {
                    if let (ExprKind::Ident(_), Some(t)) = (&target.kind, rhs) {
                        if let Some(dest) = self.resolve_ident(b, target.span) { b.emit(Quad::assign(dest, t)); }
                    }
                }
            }
            StmtKind::While(cond, body) => self.gen_loop(b, Some(cond), body),
            StmtKind::DoWhile(body, cond) => {
                let (l_start, l_cond, l_end) = (b.new_label(), b.new_label(), b.new_label());
                b.loop_stack.push((l_cond, l_end));
                b.emit(Quad::label(l_start));
                self.gen_expr(b, body, false);
                b.emit(Quad::label(l_cond));
                if let Some(c) = self.gen_expr(b, cond, true) {
                    b.emit(Quad::if_jump(true, c, l_start));
                }
                b.emit(Quad::label(l_end));
                b.loop_stack.pop();
            }
            StmtKind::Loop(body) => self.gen_loop(b, None, body),
            StmtKind::For(var, span, iter, body) => {
                let ExprKind::Range(start, end) = &iter.kind else { return };
                let start_val = self.gen_expr(b, start, true);
                let sym_id = self.resolver.symbol_by_span.get(span).copied();
                let loop_var = b.bind_local(var, sym_id, Ty::Int);
                if let Some(sv) = start_val { b.emit(Quad::assign(Operand::Var(loop_var.clone()), sv)); }
                let t_end = b.new_temp(Ty::Int);
                if let Some(ev) = self.gen_expr(b, end, true) { b.emit(Quad::assign(t_end.clone(), ev)); }

                let (l_cond, l_step, l_end) = (b.new_label(), b.new_label(), b.new_label());
                b.loop_stack.push((l_step, l_end));
                b.emit(Quad::label(l_cond));
                let t_cmp = b.temp_binary(TacOp::Lt, Ty::Bool, Operand::Var(loop_var.clone()), t_end);
                b.emit(Quad::if_jump(false, t_cmp, l_end));
                self.gen_expr(b, body, false);
                b.emit(Quad::label(l_step));
                let t_next = b.temp_binary(TacOp::Add, Ty::Int, Operand::Var(loop_var.clone()), Operand::Int(1));
                b.emit(Quad::assign(Operand::Var(loop_var), t_next));
                b.emit(Quad::goto(l_cond));
                b.emit(Quad::label(l_end));
                b.loop_stack.pop();
            }
            StmtKind::Break => if let Some(&(_, l_break)) = b.loop_stack.last() { b.emit(Quad::goto(l_break)); },
            StmtKind::Continue => if let Some(&(l_cont, _)) = b.loop_stack.last() { b.emit(Quad::goto(l_cont)); },
            StmtKind::Semi(e) | StmtKind::Expr(e) => { self.gen_expr(b, e, false); }
            StmtKind::Item(ItemKind::Function(func)) => { let f = self.lower_function(func); self.lifted.push(f); }
            StmtKind::Item(_) | StmtKind::Empty => {}
        }
    }

    /// Lowers an expression and returns its result operand (`None` for `void`/`never`).
    /// When `need_value` is `false`, `if` lowers in statement form without a result temp.
    fn gen_expr(&mut self, b: &mut FnBuilder, expr: &Expr, need_value: bool) -> Option<Operand> {
        match &expr.kind {
            ExprKind::Lit(Literal::Int(raw)) => raw.parse::<i32>().ok().map(Operand::Int),
            ExprKind::Lit(Literal::Bool(v)) => Some(Operand::Bool(*v)),
            ExprKind::Lit(Literal::Str(s)) => Some(Operand::Str(s.clone())),
            ExprKind::Ident(_) => self.resolve_ident(b, expr.span),
            ExprKind::Unary(UnOp::Neg, operand) => {
                if let ExprKind::Lit(Literal::Int(raw)) = &operand.kind {
                    return format!("-{raw}").parse::<i32>().ok().map(Operand::Int);
                }
                let v = self.gen_expr(b, operand, true)?;
                Some(b.temp_unary(TacOp::Neg, Ty::Int, v))
            }
            ExprKind::Unary(UnOp::Not, operand) => {
                let v = self.gen_expr(b, operand, true)?;
                Some(b.temp_unary(TacOp::Not, Ty::Bool, v))
            }
            ExprKind::Binary(l, BinOp::And, r) => self.gen_short_circuit(b, l, r, false),
            ExprKind::Binary(l, BinOp::Or, r) => self.gen_short_circuit(b, l, r, true),
            ExprKind::Binary(l, op, r) => {
                let (lv, rv) = (self.gen_expr(b, l, true)?, self.gen_expr(b, r, true)?);
                let (tac_op, ty) = match op {
                    BinOp::Add => (TacOp::Add, Ty::Int), BinOp::Sub => (TacOp::Sub, Ty::Int),
                    BinOp::Mul => (TacOp::Mul, Ty::Int), BinOp::Div => (TacOp::Div, Ty::Int),
                    BinOp::Rem => (TacOp::Rem, Ty::Int),
                    BinOp::Eq => (TacOp::Eq, Ty::Bool),  BinOp::Ne => (TacOp::Ne, Ty::Bool),
                    BinOp::Lt => (TacOp::Lt, Ty::Bool),  BinOp::Le => (TacOp::Le, Ty::Bool),
                    BinOp::Gt => (TacOp::Gt, Ty::Bool),  BinOp::Ge => (TacOp::Ge, Ty::Bool),
                    BinOp::And | BinOp::Or => unreachable!(),
                };
                Some(b.temp_binary(tac_op, ty, lv, rv))
            }
            ExprKind::Block(block) => self.gen_block(b, block, need_value),
            ExprKind::If(c, t, e) => self.gen_if(b, c, t, e.as_deref(), need_value),
            ExprKind::Call(callee, args) => self.gen_call(b, callee, args),
            ExprKind::Return(opt) => {
                let val = opt.as_deref().and_then(|e| self.gen_expr(b, e, true));
                b.emit(Quad::ret(val));
                None
            }
            _ => None,
        }
    }

    /// Lowers short-circuit `&&` (`is_or = false`) and `||` (`is_or = true`),
    /// skipping evaluation of `r` whenever `l` already determines the result.
    fn gen_short_circuit(&mut self, b: &mut FnBuilder, l: &Expr, r: &Expr, is_or: bool) -> Option<Operand> {
        let (t_res, l_end) = (b.new_temp(Ty::Bool), b.new_label());
        b.emit(Quad::assign(t_res.clone(), Operand::Bool(is_or)));
        if let Some(lv) = self.gen_expr(b, l, true) { b.emit(Quad::if_jump(is_or, lv, l_end)); }
        if let Some(rv) = self.gen_expr(b, r, true) { b.emit(Quad::assign(t_res.clone(), rv)); }
        b.emit(Quad::label(l_end));
        Some(t_res)
    }

    /// Lowers `if` in three forms: statement `if`, `bool`-valued `if` without `else`
    /// (defaulting to `false`), and `if`/`else` with lazy result-temp typing for diverging branches.
    fn gen_if(
        &mut self,
        b: &mut FnBuilder,
        cond: &Expr,
        then_b: &Expr,
        else_opt: Option<&Expr>,
        need_value: bool,
    ) -> Option<Operand> {
        let Some(else_b) = else_opt else {
            let t_res = need_value.then(|| {
                let t = b.new_temp(Ty::Bool);
                b.emit(Quad::assign(t.clone(), Operand::Bool(false)));
                t
            });
            let l_end = b.new_label();
            if let Some(c) = self.gen_expr(b, cond, true) { b.emit(Quad::if_jump(false, c, l_end)); }
            if let (Some(res), Some(tv)) = (&t_res, self.gen_expr(b, then_b, need_value)) {
                b.emit(Quad::assign(res.clone(), tv));
            }
            b.emit(Quad::label(l_end));
            return t_res;
        };

        // Reserve a result temp if needed; patch its `Ty` from whichever branch yields a value.
        let t_id = need_value.then(|| { let id = b.temp_types.len(); b.temp_types.push(Ty::Void); id });
        let mut wrote = false;
        let (l_else, l_end) = (b.new_label(), b.new_label());
        if let Some(c) = self.gen_expr(b, cond, true) { b.emit(Quad::if_jump(false, c, l_else)); }

        if let (Some(id), Some(v)) = (t_id, self.gen_expr(b, then_b, need_value)) {
            b.temp_types[id] = lookup_operand_ty(&v, &b.var_types, &b.temp_types, &self.globals);
            b.emit(Quad::assign(Operand::Temp(id), v));
            wrote = true;
        }
        b.emit(Quad::goto(l_end));
        b.emit(Quad::label(l_else));
        if let (Some(id), Some(v)) = (t_id, self.gen_expr(b, else_b, need_value)) {
            b.temp_types[id] = lookup_operand_ty(&v, &b.var_types, &b.temp_types, &self.globals);
            b.emit(Quad::assign(Operand::Temp(id), v));
            wrote = true;
        }
        b.emit(Quad::label(l_end));
        t_id.filter(|_| wrote).map(Operand::Temp)
    }

    /// Lowers built-in `print` and user function calls, evaluating all arguments
    /// before emitting `Param` quads so nested calls never interleave.
    fn gen_call(&mut self, b: &mut FnBuilder, callee: &Expr, args: &[Expr]) -> Option<Operand> {
        let ExprKind::Ident(ident) = &callee.kind else { return None };
        match self.resolver.results.get(&callee.span).copied() {
            Some(Res::Builtin(Builtin::Print)) => {
                if let Some(val) = args.first().and_then(|a| self.gen_expr(b, a, true)) { b.emit(Quad::print(val)); }
                None
            }
            Some(Res::Symbol(id)) if self.resolver.symbols[id].kind == SymbolKind::Fn => {
                // Evaluate all args before emitting `Param` so nested calls stay contiguous.
                let vals: Vec<_> = args.iter().filter_map(|a| self.gen_expr(b, a, true)).collect();
                for v in &vals { b.emit(Quad::param(v.clone())); }
                let name = self.fn_names.get(&id).cloned().unwrap_or_else(|| ident.clone());
                let ret_ty = self.checker.fn_sigs.get(&id).map_or(Ty::Void, |s| s.ret.clone());
                let dest = (ret_ty != Ty::Void).then(|| b.new_temp(ret_ty));
                b.emit(Quad::call(name, vals.len(), dest.clone()));
                dest
            }
            _ => None,
        }
    }

    /// Maps a name-use `Span` through `Resolver.results` to its unique local or global `Var`.
    fn resolve_ident(&self, b: &FnBuilder, use_span: Span) -> Option<Operand> {
        match self.resolver.results.get(&use_span).copied() {
            Some(Res::Symbol(id)) => match self.resolver.symbols[id].kind {
                SymbolKind::Local | SymbolKind::Param => b.local_names.get(&id).cloned().map(Operand::Var),
                SymbolKind::Const | SymbolKind::Static | SymbolKind::TopLevelLet => {
                    self.global_names.get(&id).cloned().map(Operand::Var)
                }
                SymbolKind::Fn => None,
            },
            _ => None,
        }
    }
}
