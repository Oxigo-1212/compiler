use std::collections::HashMap;
use std::fmt;

use lrpar::Span;

use crate::ast::{BinOp, Block, Expr, ExprKind, Function, ItemKind, Let, Literal, Stmt, StmtKind, UnOp};
use crate::symbol::{Builtin, DefId, Res, Resolver};
use crate::typeck::{Ty, TypeChecker};

pub type LabelId = usize;
pub type TempId = usize;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Operand {
    Int(i32),
    Bool(bool),
    Str(String),
    Var(String),
    Temp(TempId),
    Label(LabelId),
    Func(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TacOp {
    Assign,
    Neg, Not,
    Add, Sub, Mul, Div, Rem,
    Eq, Ne, Lt, Le, Gt, Ge,
    Label, Goto, IfTrue, IfFalse,
    Print, Param, Call, Return,
}

impl TacOp {
    fn bin_sym(self) -> Option<&'static str> {
        Some(match self {
            Self::Add => "+", Self::Sub => "-", Self::Mul => "*",
            Self::Div => "/", Self::Rem => "%",
            Self::Eq => "==", Self::Ne => "!=",
            Self::Lt => "<",  Self::Le => "<=",
            Self::Gt => ">",  Self::Ge => ">=",
            _ => return None,
        })
    }
}

/// Dragon Book §6.2 quadruple `(op, arg1, arg2, result)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Quad {
    pub op: TacOp,
    pub arg1: Option<Operand>,
    pub arg2: Option<Operand>,
    pub result: Option<Operand>,
}

impl Quad {
    fn new(op: TacOp, arg1: Option<Operand>, arg2: Option<Operand>, result: Option<Operand>) -> Self {
        Self { op, arg1, arg2, result }
    }
    pub fn assign(dest: Operand, src: Operand) -> Self { Self::new(TacOp::Assign, Some(src), None, Some(dest)) }
    pub fn unary(op: TacOp, dest: Operand, src: Operand) -> Self { Self::new(op, Some(src), None, Some(dest)) }
    pub fn binary(op: TacOp, dest: Operand, l: Operand, r: Operand) -> Self { Self::new(op, Some(l), Some(r), Some(dest)) }
    pub fn label(id: LabelId) -> Self { Self::new(TacOp::Label, Some(Operand::Label(id)), None, None) }
    pub fn goto(id: LabelId) -> Self { Self::new(TacOp::Goto, Some(Operand::Label(id)), None, None) }
    pub fn if_jump(is_true: bool, cond: Operand, target: LabelId) -> Self {
        Self::new(if is_true { TacOp::IfTrue } else { TacOp::IfFalse }, Some(cond), Some(Operand::Label(target)), None)
    }
    pub fn print(val: Operand) -> Self { Self::new(TacOp::Print, Some(val), None, None) }
    pub fn param(arg: Operand) -> Self { Self::new(TacOp::Param, Some(arg), None, None) }
    pub fn call(name: String, argc: usize, dest: Option<Operand>) -> Self {
        Self::new(TacOp::Call, Some(Operand::Func(name)), Some(Operand::Int(argc as i32)), dest)
    }
    pub fn ret(val: Option<Operand>) -> Self { Self::new(TacOp::Return, val, None, None) }
}

#[derive(Debug, Clone)]
pub struct TacFunction {
    pub name: String,
    pub params: Vec<(String, Ty)>,
    pub ret_ty: Ty,
    pub var_types: HashMap<String, Ty>,
    pub temp_types: Vec<Ty>,
    pub quads: Vec<Quad>,
}

impl TacFunction {
    /// Returns the resolved `Ty` of any value operand within this function.
    pub fn operand_ty(&self, op: &Operand, globals: &[(String, Ty)]) -> Ty {
        lookup_operand_ty(op, &self.var_types, &self.temp_types, globals)
    }
}

#[derive(Debug, Clone)]
pub struct TacProgram {
    pub globals: Vec<(String, Ty)>,
    pub init_quads: Vec<Quad>,
    pub init_temp_types: Vec<Ty>,
    pub functions: Vec<TacFunction>,
}

/// Resolves the `Ty` of any value operand using local var, temp, and global type tables.
fn lookup_operand_ty(
    op: &Operand,
    vars: &HashMap<String, Ty>,
    temps: &[Ty],
    globals: &[(String, Ty)],
) -> Ty {
    match op {
        Operand::Int(_) => Ty::Int,
        Operand::Bool(_) => Ty::Bool,
        Operand::Str(_) => Ty::Str,
        Operand::Temp(id) => temps.get(*id).cloned().unwrap_or(Ty::Err),
        Operand::Var(name) => vars
            .get(name)
            .cloned()
            .or_else(|| globals.iter().find(|(g, _)| g == name).map(|(_, t)| t.clone()))
            .unwrap_or(Ty::Err),
        Operand::Label(_) | Operand::Func(_) => Ty::Void,
    }
}

// ---- Textual formatting ----

fn format_ty(ty: &Ty) -> String {
    match ty {
        Ty::Int => "int".into(), Ty::Bool => "bool".into(), Ty::Str => "str".into(),
        Ty::Void => "void".into(), Ty::Never => "never".into(), Ty::Range => "range".into(),
        Ty::Struct(id) => format!("struct#{id}"),
        Ty::Array(el, n) => format!("[{}, {n}]", format_ty(el)),
        Ty::Err => "<error>".into(),
    }
}

fn write_quads(f: &mut fmt::Formatter<'_>, quads: &[Quad]) -> fmt::Result {
    for q in quads {
        if q.op == TacOp::Label { writeln!(f, "{q}")?; } else { writeln!(f, "    {q}")?; }
    }
    Ok(())
}

impl fmt::Display for Operand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Operand::Int(n) => write!(f, "{n}"),
            Operand::Bool(b) => write!(f, "{b}"),
            Operand::Str(s) => write!(f, "{s:?}"),
            Operand::Var(name) | Operand::Func(name) => write!(f, "{name}"),
            Operand::Temp(id) => write!(f, "t{id}"),
            Operand::Label(id) => write!(f, "L{id}"),
        }
    }
}

impl fmt::Display for Quad {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (a1, a2, res) = (self.arg1.as_ref(), self.arg2.as_ref(), self.result.as_ref());
        if let Some(sym) = self.op.bin_sym() {
            return write!(f, "{} = {} {sym} {}", res.unwrap(), a1.unwrap(), a2.unwrap());
        }
        match self.op {
            TacOp::Assign => write!(f, "{} = {}", res.unwrap(), a1.unwrap()),
            TacOp::Neg => write!(f, "{} = -{}", res.unwrap(), a1.unwrap()),
            TacOp::Not => write!(f, "{} = !{}", res.unwrap(), a1.unwrap()),
            TacOp::Label => write!(f, "{}:", a1.unwrap()),
            TacOp::Goto => write!(f, "goto {}", a1.unwrap()),
            TacOp::IfTrue => write!(f, "if {} goto {}", a1.unwrap(), a2.unwrap()),
            TacOp::IfFalse => write!(f, "ifFalse {} goto {}", a1.unwrap(), a2.unwrap()),
            TacOp::Print => write!(f, "print {}", a1.unwrap()),
            TacOp::Param => write!(f, "param {}", a1.unwrap()),
            TacOp::Call => match res {
                Some(r) => write!(f, "{r} = call {}, {}", a1.unwrap(), a2.unwrap()),
                None => write!(f, "call {}, {}", a1.unwrap(), a2.unwrap()),
            },
            TacOp::Return => match a1 {
                Some(v) => write!(f, "return {v}"),
                None => write!(f, "return"),
            },
            _ => unreachable!(),
        }
    }
}

impl fmt::Display for TacFunction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let params: Vec<_> = self.params.iter().map(|(n, t)| format!("{n}: {}", format_ty(t))).collect();
        writeln!(f, "fn {}({}) -> {}:", self.name, params.join(", "), format_ty(&self.ret_ty))?;
        write_quads(f, &self.quads)
    }
}

impl fmt::Display for TacProgram {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if !self.globals.is_empty() {
            for (name, ty) in &self.globals { writeln!(f, "global {name}: {}", format_ty(ty))?; }
            if !self.init_quads.is_empty() {
                writeln!(f, "init:")?;
                write_quads(f, &self.init_quads)?;
            }
            writeln!(f)?;
        }
        for (i, func) in self.functions.iter().enumerate() {
            if i > 0 { writeln!(f)?; }
            write!(f, "{func}")?;
        }
        Ok(())
    }
}

// ---- Per-function builder ----

/// Isolated per-function lowering state so lifting nested functions never
/// interleaves temporaries, labels, or loop targets with the enclosing function.
struct FnBuilder {
    fn_name: String,
    quads: Vec<Quad>,
    var_types: HashMap<String, Ty>,
    temp_types: Vec<Ty>,
    local_names: HashMap<Span, String>,
    next_var: usize,
    next_label: usize,
    loop_stack: Vec<(LabelId, LabelId)>, // (continue_label, break_label)
}

impl FnBuilder {
    fn new(fn_name: String) -> Self {
        Self {
            fn_name,
            quads: Vec::new(),
            var_types: HashMap::new(),
            temp_types: Vec::new(),
            local_names: HashMap::new(),
            next_var: 0,
            next_label: 0,
            loop_stack: Vec::new(),
        }
    }

    fn emit(&mut self, quad: Quad) { self.quads.push(quad); }

    fn new_temp(&mut self, ty: Ty) -> Operand {
        let id = self.temp_types.len();
        self.temp_types.push(ty);
        Operand::Temp(id)
    }

    fn temp_unary(&mut self, op: TacOp, ty: Ty, src: Operand) -> Operand {
        let t = self.new_temp(ty);
        self.emit(Quad::unary(op, t.clone(), src));
        t
    }

    fn temp_binary(&mut self, op: TacOp, ty: Ty, l: Operand, r: Operand) -> Operand {
        let t = self.new_temp(ty);
        self.emit(Quad::binary(op, t.clone(), l, r));
        t
    }

    fn new_label(&mut self) -> LabelId {
        let id = self.next_label;
        self.next_label += 1;
        id
    }

    /// Assigns a scope-unique TAC name (`<name>_<n>`) for a local declaration `Span`
    /// and records its `Ty` in `var_types`.
    fn bind_local(&mut self, name: &str, span: Span, ty: Ty) -> String {
        let unique = format!("{name}_{}", self.next_var);
        self.next_var += 1;
        self.local_names.insert(span, unique.clone());
        self.var_types.insert(unique.clone(), ty);
        unique
    }
}

// ---- AST -> TAC generator ----

pub struct TacGen<'a> {
    resolver: &'a Resolver,
    checker: &'a TypeChecker<'a>,
    global_names: HashMap<DefId, String>,
    globals: Vec<(String, Ty)>,
    fn_names: HashMap<DefId, String>,
    functions: Vec<TacFunction>,
    lifted: Vec<TacFunction>,
}

impl<'a> TacGen<'a> {
    pub fn new(resolver: &'a Resolver, checker: &'a TypeChecker<'a>) -> Self {
        Self {
            resolver,
            checker,
            global_names: HashMap::new(),
            globals: Vec::new(),
            fn_names: HashMap::new(),
            functions: Vec::new(),
            lifted: Vec::new(),
        }
    }

    /// Lowers a resolved and type-checked AST into a `TacProgram`:
    /// 1. Register top-level function and global names (order-independent).
    /// 2. Lower module-level initializers into `init_quads`.
    /// 3. Lower each top-level function and append any lifted nested helpers.
    pub fn generate(mut self, items: &[ItemKind]) -> TacProgram {
        for item in items {
            match item {
                ItemKind::Function(v) => {
                    if let Some(&id) = self.resolver.def_by_span.get(&v.node.span) {
                        self.fn_names.insert(id, v.node.name.clone());
                    }
                }
                ItemKind::Const(v) | ItemKind::Static(v) => self.register_global(&v.node),
                ItemKind::Let(l) => self.register_global(l),
                _ => {}
            }
        }

        let mut init = FnBuilder::new("init".into());
        for item in items {
            match item {
                ItemKind::Const(v) | ItemKind::Static(v) => self.lower_global_init(&mut init, &v.node),
                ItemKind::Let(l) => self.lower_global_init(&mut init, l),
                _ => {}
            }
        }

        for item in items {
            if let ItemKind::Function(v) = item {
                let func = self.lower_function(&v.node);
                self.functions.push(func);
                self.functions.append(&mut self.lifted);
            }
        }

        TacProgram {
            globals: self.globals,
            init_quads: init.quads,
            init_temp_types: init.temp_types,
            functions: self.functions,
        }
    }

    /// Registers a module-level `const`/`static`/`let` under a unique `g_<name>_<id>` name.
    fn register_global(&mut self, l: &Let) {
        if let Some(&id) = self.resolver.def_by_span.get(&l.span) {
            let unique = format!("g_{}_{id}", l.name);
            let ty = self.checker.item_types.get(&id).cloned().unwrap_or(Ty::Err);
            self.global_names.insert(id, unique.clone());
            self.globals.push((unique, ty));
        }
    }

    /// Lowers a single module-level variable initializer into `init_quads`.
    fn lower_global_init(&mut self, b: &mut FnBuilder, l: &Let) {
        let Some(name) = self.resolver.def_by_span.get(&l.span).and_then(|id| self.global_names.get(id)).cloned() else { return };
        if let Some(val) = self.gen_expr(b, &l.value, true) {
            b.emit(Quad::assign(Operand::Var(name), val));
        }
    }

    /// Lowers one function (top-level or nested): binds parameters, lowers the body,
    /// and emits a final `Return` for tail expressions or `void` functions.
    fn lower_function(&mut self, func: &Function) -> TacFunction {
        let def_id = self.resolver.def_by_span.get(&func.span).copied();
        let name = def_id.and_then(|id| self.fn_names.get(&id)).cloned().unwrap_or_else(|| func.name.clone());
        let ret_ty = def_id.and_then(|id| self.checker.fn_sigs.get(&id)).map_or(Ty::Void, |s| s.ret.clone());

        let mut b = FnBuilder::new(name.clone());
        let params = func.parameters.iter().map(|p| {
            let ty = self.checker.local_types.get(&p.span).cloned().unwrap_or(Ty::Err);
            (b.bind_local(&p.name, p.span, ty.clone()), ty)
        }).collect();

        let need_value = ret_ty != Ty::Void;
        let tail = self.gen_block(&mut b, &func.body, need_value);
        if need_value {
            if let Some(v) = tail { b.emit(Quad::ret(Some(v))); }
        } else if !matches!(b.quads.last().map(|q| q.op), Some(TacOp::Return)) {
            b.emit(Quad::ret(None));
        }

        TacFunction { name, params, ret_ty, var_types: b.var_types, temp_types: b.temp_types, quads: b.quads }
    }

    /// Pre-registers nested `fn` names in `block` (enabling forward/mutual calls),
    /// lowers all statements in order, then lowers the optional tail expression.
    fn gen_block(&mut self, b: &mut FnBuilder, block: &Block, need_value: bool) -> Option<Operand> {
        // Pre-register nested `fn` names in this block before lowering any bodies.
        for stmt in &block.stmts {
            if let StmtKind::Item(ItemKind::Function(v)) = &stmt.kind {
                if let Some(&id) = self.resolver.def_by_span.get(&v.node.span) {
                    self.fn_names.insert(id, format!("{}${}_{id}", b.fn_name, v.node.name));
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
                let ty = self.checker.local_types.get(&l.span).cloned().unwrap_or(Ty::Err);
                let var = b.bind_local(&l.name, l.span, ty);
                if let Some(v) = val { b.emit(Quad::assign(Operand::Var(var), v)); }
            }
            StmtKind::Assign(targets, values) => {
                if targets.len() == 1 {
                    if let (ExprKind::Path(p), Some(val)) = (&targets[0].kind, self.gen_expr(b, &values[0], true)) {
                        if let Some(dest) = self.resolve_path(b, p.pos) { b.emit(Quad::assign(dest, val)); }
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
                    if let (ExprKind::Path(p), Some(t)) = (&target.kind, rhs) {
                        if let Some(dest) = self.resolve_path(b, p.pos) { b.emit(Quad::assign(dest, t)); }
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
                let loop_var = b.bind_local(var, *span, Ty::Int);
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
            StmtKind::Item(ItemKind::Function(v)) => { let f = self.lower_function(&v.node); self.lifted.push(f); }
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
            ExprKind::Path(p) => self.resolve_path(b, p.pos),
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
        let ExprKind::Path(path) = &callee.kind else { return None };
        match self.resolver.results.get(&path.pos).copied() {
            Some(Res::Builtin(Builtin::Print)) => {
                if let Some(val) = args.first().and_then(|a| self.gen_expr(b, a, true)) { b.emit(Quad::print(val)); }
                None
            }
            Some(Res::Item(id)) => {
                // Evaluate all args before emitting `Param` so nested calls stay contiguous.
                let vals: Vec<_> = args.iter().filter_map(|a| self.gen_expr(b, a, true)).collect();
                for v in &vals { b.emit(Quad::param(v.clone())); }
                let name = self.fn_names.get(&id).cloned().unwrap_or_else(|| path.segments.join("::"));
                let ret_ty = self.checker.fn_sigs.get(&id).map_or(Ty::Void, |s| s.ret.clone());
                let dest = (ret_ty != Ty::Void).then(|| b.new_temp(ret_ty));
                b.emit(Quad::call(name, vals.len(), dest.clone()));
                dest
            }
            _ => None,
        }
    }

    /// Maps a name-use `Span` through `Resolver.results` to its unique local or global `Var`.
    fn resolve_path(&self, b: &FnBuilder, use_span: Span) -> Option<Operand> {
        match self.resolver.results.get(&use_span).copied() {
            Some(Res::Local(s)) => b.local_names.get(&s).cloned().map(Operand::Var),
            Some(Res::Item(id)) => self.global_names.get(&id).cloned().map(Operand::Var),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn compile_to_tac(src: &str) -> TacProgram {
        let lexerdef = crate::lexer_l::lexerdef();
        let lexer = lexerdef.lexer(src);
        let (result, errs) = crate::parser_y::parse(&lexer);
        assert!(errs.is_empty(), "parse errors: {errs:?}");
        let tree = match result { Some(Ok(t)) => t, _ => panic!("AST build failed") };

        let mut resolver = Resolver::new();
        resolver.resolve(&tree);
        assert!(resolver.errors.is_empty(), "resolve errors: {:?}", resolver.errors);

        let mut checker = TypeChecker::new(&resolver);
        checker.check(&tree);
        assert!(checker.errors.is_empty(), "type errors: {:?}", checker.errors);

        TacGen::new(&resolver, &checker).generate(&tree)
    }

    #[test]
    fn expressions_and_precedence() {
        let tac = compile_to_tac(
            "fn main() {
                let a: int = 1 + 2 * 3;
                let b: int = -a;
                let min_i: int = -2147483648;
                let flag: bool = !true;
                print(a + b + min_i);
                print(flag);
            }",
        );
        let f = &tac.functions[0];
        let text = format!("{f}");
        assert!(text.contains("t0 = 2 * 3") && text.contains("t1 = 1 + t0"), "{text}");
        assert!(text.contains("t2 = -a_0") && text.contains("min_i_2 = -2147483648"), "{text}");
        assert!(text.contains("t3 = !true"), "{text}");
        assert_eq!(f.operand_ty(&Operand::Var("flag_3".into()), &tac.globals), Ty::Bool);
    }

    #[test]
    fn short_circuit_and_or() {
        let tac = compile_to_tac(
            "fn main() { let a: bool = true; let b: bool = false; print(a && b); print(a || b); }",
        );
        let text = format!("{}", tac.functions[0]);
        assert!(text.contains("t0 = false\n    ifFalse a_0 goto L0"), "{text}");
        assert!(text.contains("t1 = true\n    if a_0 goto L1"), "{text}");
    }

    #[test]
    fn scope_distinct_variable_names() {
        let tac = compile_to_tac(
            "fn main() { let x: int = 1; { let x: int = 2; print(x); } print(x); }",
        );
        let text = format!("{}", tac.functions[0]);
        assert!(text.contains("x_0 = 1\n    x_1 = 2\n    print x_1\n    print x_0"), "{text}");
    }

    #[test]
    fn single_and_swap_assignment() {
        let tac = compile_to_tac(
            "fn main() { let mut a: int = 1; let mut b: int = 2; a = a + 1; a, b = b, a; print(a); }",
        );
        let text = format!("{}", tac.functions[0]);
        assert!(text.contains("t0 = a_0 + 1\n    a_0 = t0"), "{text}");
        assert!(text.contains("t1 = b_1\n    t2 = a_0\n    a_0 = t1\n    b_1 = t2"), "{text}");
    }

    #[test]
    fn if_else_and_if_without_else() {
        let tac = compile_to_tac(
            "fn pick(c: bool) -> int {
                let x: int = if c { return 0; } else { 1 };
                let b: bool = if c { true };
                if b { print(x); }
                x
            }",
        );
        let f = &tac.functions[0];
        let text = format!("{f}");
        assert!(text.contains("return 0\n    goto L1\nL0:\n    t0 = 1\nL1:"), "{text}");
        assert_eq!(f.temp_types[0], Ty::Int);
        assert!(text.contains("t1 = false\n    ifFalse c_0 goto L2\n    t1 = true\nL2:"), "{text}");
        assert!(text.contains("return x_1"), "{text}");
    }

    #[test]
    fn loops_for_break_and_continue() {
        let tac = compile_to_tac(
            "fn main() {
                let mut sum: int = 0;
                for i in 0 .. 5 {
                    if i == 2 { continue; }
                    if i == 4 { break; }
                    sum = sum + i;
                }
                print(sum);
            }",
        );
        let text = format!("{}", tac.functions[0]);
        assert!(text.contains("L0:\n    t1 = i_1 < t0\n    ifFalse t1 goto L2"), "{text}");
        assert!(text.contains("goto L1") && text.contains("goto L2"), "{text}");
        assert!(text.contains("L1:\n    t5 = i_1 + 1\n    i_1 = t5\n    goto L0\nL2:"), "{text}");
    }

    #[test]
    fn nested_calls_and_lifted_nested_function() {
        let tac = compile_to_tac(
            "fn add(a: int, b: int) -> int { a + b }
             fn main() {
                fn double(n: int) -> int { n * 2 }
                print(add(double(1), double(2)));
            }",
        );
        assert_eq!(tac.functions.len(), 3);
        let text = format!("{}", tac.functions.iter().find(|f| f.name == "main").unwrap());
        assert!(
            text.contains("param 1\n    t0 = call main$double_")
                && text.contains("param 2\n    t1 = call main$double_")
                && text.contains("param t0\n    param t1\n    t2 = call add, 2"),
            "{text}"
        );
    }

    #[test]
    fn do_while_with_continue_and_break() {
        let tac = compile_to_tac(
            "fn main() {
                let mut n: int = 0;
                do {
                    n = n + 1;
                    if n == 2 { continue; }
                    if n == 4 { break; }
                    print(n);
                } while n < 10;
            }",
        );
        let text = format!("{}", tac.functions[0]);
        // L0 = start, L1 = cond (`continue` target), L2 = end (`break` target)
        assert!(text.contains("L0:\n    t0 = n_0 + 1"), "{text}");
        assert!(text.contains("goto L1") && text.contains("goto L2"), "{text}");
        assert!(text.contains("L1:\n    t3 = n_0 < 10\n    if t3 goto L0\nL2:"), "{text}");
    }

    #[test]
    fn globals_and_textual_export() {
        let tac = compile_to_tac("const BASE: int = 10; fn main() { print(BASE + 5); }");
        let text = format!("{tac}");
        assert!(text.contains("global g_BASE_0: int") && text.contains("init:\n    g_BASE_0 = 10"), "{text}");
        assert!(text.contains("t0 = g_BASE_0 + 5\n    print t0\n    return"), "{text}");
    }
}
