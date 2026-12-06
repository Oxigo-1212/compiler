use std::collections::HashMap;
use std::fmt;

use lrpar::Span;

use crate::ast::{BinOp, Block, Expr, Function, ItemKind, Let, Literal, Stmt, UnOp};
use crate::symbol::{Builtin, DefId, Res, Resolver};
use crate::typeck::{Ty, TypeChecker};

pub type LabelId = usize;
pub type TempId = usize;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Operand {
    Int(i32),
    Bool(bool),
    Str(String),
    /// Scope-unique internal variable name (e.g. `x_0`, `x_1`).
    Var(String),
    /// Fresh compiler temporary (`t0`, `t1`, ...).
    Temp(TempId),
    /// Branch target label (`L0`, `L1`, ...).
    Label(LabelId),
    /// Target function name for `TacOp::Call`.
    Func(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TacOp {
    // Copy
    Assign,
    // Unary
    Neg,
    Not,
    // Binary arithmetic (int -> int)
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    // Binary comparisons (-> bool, represented as 0/1 on the JVM)
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    // Control flow
    Label,
    Goto,
    IfTrue,
    IfFalse,
    // Output and function calls
    Print,
    Param,
    Call,
    Return,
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
    pub fn assign(dest: Operand, src: Operand) -> Self {
        Self { op: TacOp::Assign, arg1: Some(src), arg2: None, result: Some(dest) }
    }

    pub fn unary(op: TacOp, dest: Operand, src: Operand) -> Self {
        Self { op, arg1: Some(src), arg2: None, result: Some(dest) }
    }

    pub fn binary(op: TacOp, dest: Operand, lhs: Operand, rhs: Operand) -> Self {
        Self { op, arg1: Some(lhs), arg2: Some(rhs), result: Some(dest) }
    }

    pub fn label(id: LabelId) -> Self {
        Self { op: TacOp::Label, arg1: Some(Operand::Label(id)), arg2: None, result: None }
    }

    pub fn goto(id: LabelId) -> Self {
        Self { op: TacOp::Goto, arg1: Some(Operand::Label(id)), arg2: None, result: None }
    }

    pub fn if_true(cond: Operand, target: LabelId) -> Self {
        Self { op: TacOp::IfTrue, arg1: Some(cond), arg2: Some(Operand::Label(target)), result: None }
    }

    pub fn if_false(cond: Operand, target: LabelId) -> Self {
        Self { op: TacOp::IfFalse, arg1: Some(cond), arg2: Some(Operand::Label(target)), result: None }
    }

    pub fn print(val: Operand) -> Self {
        Self { op: TacOp::Print, arg1: Some(val), arg2: None, result: None }
    }

    pub fn param(arg: Operand) -> Self {
        Self { op: TacOp::Param, arg1: Some(arg), arg2: None, result: None }
    }

    pub fn call(name: String, argc: usize, dest: Option<Operand>) -> Self {
        Self {
            op: TacOp::Call,
            arg1: Some(Operand::Func(name)),
            arg2: Some(Operand::Int(argc as i32)),
            result: dest,
        }
    }

    pub fn ret(val: Option<Operand>) -> Self {
        Self { op: TacOp::Return, arg1: val, arg2: None, result: None }
    }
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
        match op {
            Operand::Int(_) => Ty::Int,
            Operand::Bool(_) => Ty::Bool,
            Operand::Str(_) => Ty::Str,
            Operand::Temp(id) => self.temp_types.get(*id).cloned().unwrap_or(Ty::Err),
            Operand::Var(name) => self
                .var_types
                .get(name)
                .cloned()
                .or_else(|| globals.iter().find(|(g, _)| g == name).map(|(_, t)| t.clone()))
                .unwrap_or(Ty::Err),
            Operand::Label(_) | Operand::Func(_) => Ty::Void,
        }
    }
}

#[derive(Debug, Clone)]
pub struct TacProgram {
    pub globals: Vec<(String, Ty)>,
    pub init_quads: Vec<Quad>,
    pub init_temp_types: Vec<Ty>,
    pub functions: Vec<TacFunction>,
}

// ---- Textual formatting ----

fn escape_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            c => out.push(c),
        }
    }
    out
}

fn format_ty(ty: &Ty) -> String {
    match ty {
        Ty::Int => "int".into(),
        Ty::Bool => "bool".into(),
        Ty::Str => "str".into(),
        Ty::Void => "void".into(),
        Ty::Never => "never".into(),
        Ty::Range => "range".into(),
        Ty::Struct(id) => format!("struct#{id}"),
        Ty::Array(el, n) => format!("[{}, {n}]", format_ty(el)),
        Ty::Err => "<error>".into(),
    }
}

impl fmt::Display for Operand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Operand::Int(n) => write!(f, "{n}"),
            Operand::Bool(b) => write!(f, "{b}"),
            Operand::Str(s) => write!(f, "\"{}\"", escape_str(s)),
            Operand::Var(name) | Operand::Func(name) => write!(f, "{name}"),
            Operand::Temp(id) => write!(f, "t{id}"),
            Operand::Label(id) => write!(f, "L{id}"),
        }
    }
}

impl fmt::Display for Quad {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let a1 = self.arg1.as_ref();
        let a2 = self.arg2.as_ref();
        let res = self.result.as_ref();
        match self.op {
            TacOp::Assign => write!(f, "{} = {}", res.unwrap(), a1.unwrap()),
            TacOp::Neg => write!(f, "{} = -{}", res.unwrap(), a1.unwrap()),
            TacOp::Not => write!(f, "{} = !{}", res.unwrap(), a1.unwrap()),
            TacOp::Add | TacOp::Sub | TacOp::Mul | TacOp::Div | TacOp::Rem
            | TacOp::Eq | TacOp::Ne | TacOp::Lt | TacOp::Le | TacOp::Gt | TacOp::Ge => {
                let sym = match self.op {
                    TacOp::Add => "+",
                    TacOp::Sub => "-",
                    TacOp::Mul => "*",
                    TacOp::Div => "/",
                    TacOp::Rem => "%",
                    TacOp::Eq => "==",
                    TacOp::Ne => "!=",
                    TacOp::Lt => "<",
                    TacOp::Le => "<=",
                    TacOp::Gt => ">",
                    TacOp::Ge => ">=",
                    _ => unreachable!(),
                };
                write!(f, "{} = {} {} {}", res.unwrap(), a1.unwrap(), sym, a2.unwrap())
            }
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
        }
    }
}

impl fmt::Display for TacFunction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "fn {}(", self.name)?;
        for (i, (name, ty)) in self.params.iter().enumerate() {
            if i > 0 {
                write!(f, ", ")?;
            }
            write!(f, "{name}: {}", format_ty(ty))?;
        }
        writeln!(f, ") -> {}:", format_ty(&self.ret_ty))?;
        for q in &self.quads {
            if q.op == TacOp::Label {
                writeln!(f, "{q}")?;
            } else {
                writeln!(f, "    {q}")?;
            }
        }
        Ok(())
    }
}

impl fmt::Display for TacProgram {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if !self.globals.is_empty() {
            for (name, ty) in &self.globals {
                writeln!(f, "global {name}: {}", format_ty(ty))?;
            }
            if !self.init_quads.is_empty() {
                writeln!(f, "init:")?;
                for q in &self.init_quads {
                    if q.op == TacOp::Label {
                        writeln!(f, "{q}")?;
                    } else {
                        writeln!(f, "    {q}")?;
                    }
                }
            }
            writeln!(f)?;
        }
        for (i, func) in self.functions.iter().enumerate() {
            if i > 0 {
                writeln!(f)?;
            }
            write!(f, "{func}")?;
        }
        Ok(())
    }
}

// ---- Per-function builder state ----

/// Isolated builder state for one function (or module init block) so lifting nested
/// functions never interleaves temporaries, labels, or loop stacks with the outer function.
struct FnBuilder {
    quads: Vec<Quad>,
    var_types: HashMap<String, Ty>,
    temp_types: Vec<Ty>,
    local_names: HashMap<Span, String>,
    next_var: usize,
    next_label: usize,
    /// `(continue_label, break_label)` for active enclosing loops.
    loop_stack: Vec<(LabelId, LabelId)>,
}

impl FnBuilder {
    fn new() -> Self {
        Self {
            quads: Vec::new(),
            var_types: HashMap::new(),
            temp_types: Vec::new(),
            local_names: HashMap::new(),
            next_var: 0,
            next_label: 0,
            loop_stack: Vec::new(),
        }
    }

    fn emit(&mut self, quad: Quad) {
        self.quads.push(quad);
    }

    fn new_temp(&mut self, ty: Ty) -> Operand {
        let id = self.temp_types.len();
        self.temp_types.push(ty);
        Operand::Temp(id)
    }

    fn new_label(&mut self) -> LabelId {
        let id = self.next_label;
        self.next_label += 1;
        id
    }

    fn bind_local(&mut self, source_name: &str, decl_span: Span, ty: Ty) -> String {
        let unique = format!("{source_name}_{}", self.next_var);
        self.next_var += 1;
        self.local_names.insert(decl_span, unique.clone());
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
        }
    }

    /// Lowers a resolved and type-checked AST into a `TacProgram`.
    pub fn generate(mut self, items: &[ItemKind]) -> TacProgram {
        // 1. Assign unique names to all globals and functions (including nested `fn`s).
        self.collect_names(items, None);

        // 2. Lower module-level variable initializers into `init_quads`.
        let mut init_builder = FnBuilder::new();
        for item in items {
            match item {
                ItemKind::Const(v) | ItemKind::Static(v) => {
                    self.lower_global_init(&mut init_builder, &v.node);
                }
                ItemKind::Let(l) => self.lower_global_init(&mut init_builder, l),
                _ => {}
            }
        }

        // 3. Lower every top-level function (nested functions are lifted as encountered).
        for item in items {
            if let ItemKind::Function(v) = item {
                self.lower_function(&v.node);
            }
        }

        TacProgram {
            globals: self.globals,
            init_quads: init_builder.quads,
            init_temp_types: init_builder.temp_types,
            functions: self.functions,
        }
    }

    // ---- Pass 0: pre-register global and function names ----

    fn collect_names(&mut self, items: &[ItemKind], enclosing_fn: Option<&str>) {
        for item in items {
            match item {
                ItemKind::Function(v) => self.collect_fn_name(&v.node, enclosing_fn),
                ItemKind::Const(v) | ItemKind::Static(v) => self.register_global_name(&v.node),
                ItemKind::Let(l) => self.register_global_name(l),
                _ => {}
            }
        }
    }

    fn collect_fn_name(&mut self, func: &Function, enclosing_fn: Option<&str>) {
        let Some(&def_id) = self.resolver.def_by_span.get(&func.span) else {
            return;
        };
        let tac_name = match enclosing_fn {
            None => func.name.clone(),
            Some(parent) => format!("{parent}${}_{def_id}", func.name),
        };
        self.fn_names.insert(def_id, tac_name.clone());
        self.collect_nested_fns_in_block(&func.body, &tac_name);
    }

    fn collect_nested_fns_in_block(&mut self, block: &Block, enclosing_fn: &str) {
        for stmt in &block.stmts {
            match stmt {
                Stmt::Item(ItemKind::Function(v)) => {
                    self.collect_fn_name(&v.node, Some(enclosing_fn));
                }
                Stmt::While(_, body) | Stmt::Loop(body) | Stmt::For(_, _, _, body) => {
                    self.collect_nested_fns_in_expr(body, enclosing_fn);
                }
                Stmt::Semi(e) | Stmt::Expr(e) => {
                    self.collect_nested_fns_in_expr(e, enclosing_fn);
                }
                Stmt::Declaration(l) => self.collect_nested_fns_in_expr(&l.value, enclosing_fn),
                Stmt::Assign(_, values) => {
                    for v in values {
                        self.collect_nested_fns_in_expr(v, enclosing_fn);
                    }
                }
                _ => {}
            }
        }
        if let Some(tail) = &block.tail {
            self.collect_nested_fns_in_expr(tail, enclosing_fn);
        }
    }

    fn collect_nested_fns_in_expr(&mut self, expr: &Expr, enclosing_fn: &str) {
        match expr {
            Expr::Block(b) => self.collect_nested_fns_in_block(b, enclosing_fn),
            Expr::If(c, t, e) => {
                self.collect_nested_fns_in_expr(c, enclosing_fn);
                self.collect_nested_fns_in_expr(t, enclosing_fn);
                if let Some(eb) = e {
                    self.collect_nested_fns_in_expr(eb, enclosing_fn);
                }
            }
            Expr::Unary(_, op) => self.collect_nested_fns_in_expr(op, enclosing_fn),
            Expr::Binary(l, _, r) | Expr::Range(l, r) => {
                self.collect_nested_fns_in_expr(l, enclosing_fn);
                self.collect_nested_fns_in_expr(r, enclosing_fn);
            }
            Expr::Return(Some(e)) => self.collect_nested_fns_in_expr(e, enclosing_fn),
            Expr::Call(callee, args) => {
                self.collect_nested_fns_in_expr(callee, enclosing_fn);
                for a in args {
                    self.collect_nested_fns_in_expr(a, enclosing_fn);
                }
            }
            _ => {}
        }
    }

    fn register_global_name(&mut self, l: &Let) {
        let Some(&def_id) = self.resolver.def_by_span.get(&l.span) else {
            return;
        };
        let unique = format!("g_{}_{def_id}", l.name);
        let ty = self.checker.item_types.get(&def_id).cloned().unwrap_or(Ty::Err);
        self.global_names.insert(def_id, unique.clone());
        self.globals.push((unique, ty));
    }

    // ---- Lowering helpers ----

    fn lower_global_init(&mut self, b: &mut FnBuilder, l: &Let) {
        let Some(&def_id) = self.resolver.def_by_span.get(&l.span) else {
            return;
        };
        let Some(name) = self.global_names.get(&def_id).cloned() else {
            return;
        };
        if let Some(val) = self.gen_expr(b, &l.value, true) {
            b.emit(Quad::assign(Operand::Var(name), val));
        }
    }

    fn lower_function(&mut self, func: &Function) {
        let Some(&def_id) = self.resolver.def_by_span.get(&func.span) else {
            return;
        };
        let name = self
            .fn_names
            .get(&def_id)
            .cloned()
            .unwrap_or_else(|| func.name.clone());
        let ret_ty = self
            .checker
            .fn_sigs
            .get(&def_id)
            .map(|s| s.ret.clone())
            .unwrap_or(Ty::Void);

        // Reserve slot so outer function appears before its lifted nested helpers.
        let slot = self.functions.len();
        self.functions.push(TacFunction {
            name: name.clone(),
            params: Vec::new(),
            ret_ty: ret_ty.clone(),
            var_types: HashMap::new(),
            temp_types: Vec::new(),
            quads: Vec::new(),
        });

        let mut b = FnBuilder::new();
        let mut params = Vec::with_capacity(func.parameters.len());
        for param in &func.parameters {
            let ty = self
                .checker
                .local_types
                .get(&param.span)
                .cloned()
                .unwrap_or(Ty::Err);
            let unique = b.bind_local(&param.name, param.span, ty.clone());
            params.push((unique, ty));
        }

        let need_value = ret_ty != Ty::Void;
        let tail_val = self.gen_block(&mut b, &func.body, need_value);

        if need_value {
            if let Some(v) = tail_val {
                b.emit(Quad::ret(Some(v)));
            }
        } else if !matches!(b.quads.last().map(|q| q.op), Some(TacOp::Return)) {
            b.emit(Quad::ret(None));
        }

        self.functions[slot] = TacFunction {
            name,
            params,
            ret_ty,
            var_types: b.var_types,
            temp_types: b.temp_types,
            quads: b.quads,
        };
    }

    fn gen_block(&mut self, b: &mut FnBuilder, block: &Block, need_value: bool) -> Option<Operand> {
        for stmt in &block.stmts {
            self.gen_stmt(b, stmt);
        }
        match &block.tail {
            Some(tail) => self.gen_expr(b, tail, need_value),
            None => None,
        }
    }

    fn gen_stmt(&mut self, b: &mut FnBuilder, stmt: &Stmt) {
        match stmt {
            Stmt::Declaration(l) => {
                let val = self.gen_expr(b, &l.value, true);
                let ty = self
                    .checker
                    .local_types
                    .get(&l.span)
                    .cloned()
                    .unwrap_or(Ty::Err);
                let var = b.bind_local(&l.name, l.span, ty);
                if let Some(v) = val {
                    b.emit(Quad::assign(Operand::Var(var), v));
                }
            }
            Stmt::Assign(targets, values) => {
                if targets.len() == 1 {
                    if let (Some(dest), Some(val)) = (
                        self.resolve_place_var(b, &targets[0]),
                        self.gen_expr(b, &values[0], true),
                    ) {
                        b.emit(Quad::assign(dest, val));
                    }
                    return;
                }
                // Multi-target assignment (`a, b = b, a`): snapshot all RHS values into
                // fresh temporaries first so swaps do not clobber earlier targets.
                let mut rhs_temps = Vec::with_capacity(values.len());
                for val_expr in values {
                    if let Some(v) = self.gen_expr(b, val_expr, true) {
                        let ty = self.operand_ty(b, &v);
                        let t = b.new_temp(ty);
                        b.emit(Quad::assign(t.clone(), v));
                        rhs_temps.push(Some(t));
                    } else {
                        rhs_temps.push(None);
                    }
                }
                for (target, rhs) in targets.iter().zip(rhs_temps) {
                    if let (Some(dest), Some(t)) = (self.resolve_place_var(b, target), rhs) {
                        b.emit(Quad::assign(dest, t));
                    }
                }
            }
            Stmt::While(cond, body) => {
                let l_start = b.new_label();
                let l_end = b.new_label();
                b.loop_stack.push((l_start, l_end));
                b.emit(Quad::label(l_start));
                if let Some(c) = self.gen_expr(b, cond, true) {
                    b.emit(Quad::if_false(c, l_end));
                }
                self.gen_expr(b, body, false);
                b.emit(Quad::goto(l_start));
                b.emit(Quad::label(l_end));
                b.loop_stack.pop();
            }
            Stmt::Loop(body) => {
                let l_start = b.new_label();
                let l_end = b.new_label();
                b.loop_stack.push((l_start, l_end));
                b.emit(Quad::label(l_start));
                self.gen_expr(b, body, false);
                b.emit(Quad::goto(l_start));
                b.emit(Quad::label(l_end));
                b.loop_stack.pop();
            }
            Stmt::For(var, span, iter, body) => {
                if let Expr::Range(start, end) = iter.as_ref() {
                    let start_val = self.gen_expr(b, start, true);
                    let loop_var = b.bind_local(var, *span, Ty::Int);
                    if let Some(sv) = start_val {
                        b.emit(Quad::assign(Operand::Var(loop_var.clone()), sv));
                    }
                    // Snapshot `end` once before the loop header.
                    let t_end = b.new_temp(Ty::Int);
                    if let Some(ev) = self.gen_expr(b, end, true) {
                        b.emit(Quad::assign(t_end.clone(), ev));
                    }

                    let l_cond = b.new_label();
                    let l_step = b.new_label();
                    let l_end = b.new_label();

                    // `continue` must jump to `l_step` so the loop variable increments.
                    b.loop_stack.push((l_step, l_end));
                    b.emit(Quad::label(l_cond));
                    let t_cmp = b.new_temp(Ty::Bool);
                    b.emit(Quad::binary(
                        TacOp::Lt,
                        t_cmp.clone(),
                        Operand::Var(loop_var.clone()),
                        t_end,
                    ));
                    b.emit(Quad::if_false(t_cmp, l_end));

                    self.gen_expr(b, body, false);

                    b.emit(Quad::label(l_step));
                    let t_next = b.new_temp(Ty::Int);
                    b.emit(Quad::binary(
                        TacOp::Add,
                        t_next.clone(),
                        Operand::Var(loop_var.clone()),
                        Operand::Int(1),
                    ));
                    b.emit(Quad::assign(Operand::Var(loop_var), t_next));
                    b.emit(Quad::goto(l_cond));
                    b.emit(Quad::label(l_end));
                    b.loop_stack.pop();
                }
            }
            Stmt::Break => {
                if let Some(&(_, l_break)) = b.loop_stack.last() {
                    b.emit(Quad::goto(l_break));
                }
            }
            Stmt::Continue => {
                if let Some(&(l_continue, _)) = b.loop_stack.last() {
                    b.emit(Quad::goto(l_continue));
                }
            }
            Stmt::Semi(e) | Stmt::Expr(e) => {
                self.gen_expr(b, e, false);
            }
            Stmt::Item(ItemKind::Function(v)) => {
                self.lower_function(&v.node);
            }
            Stmt::Item(_) | Stmt::Empty => {}
        }
    }

    fn gen_expr(&mut self, b: &mut FnBuilder, expr: &Expr, need_value: bool) -> Option<Operand> {
        match expr {
            Expr::Lit(Literal::Int(raw)) => raw.parse::<i32>().ok().map(Operand::Int),
            Expr::Lit(Literal::Bool(v)) => Some(Operand::Bool(*v)),
            Expr::Lit(Literal::Str(s)) => Some(Operand::Str(s.clone())),
            Expr::Path(path) => self.resolve_path_operand(b, path.pos),
            Expr::Unary(UnOp::Neg, operand) => {
                if let Expr::Lit(Literal::Int(raw)) = operand.as_ref() {
                    return format!("-{raw}").parse::<i32>().ok().map(Operand::Int);
                }
                let v = self.gen_expr(b, operand, true)?;
                let t = b.new_temp(Ty::Int);
                b.emit(Quad::unary(TacOp::Neg, t.clone(), v));
                Some(t)
            }
            Expr::Unary(UnOp::Not, operand) => {
                let v = self.gen_expr(b, operand, true)?;
                let t = b.new_temp(Ty::Bool);
                b.emit(Quad::unary(TacOp::Not, t.clone(), v));
                Some(t)
            }
            Expr::Binary(left, BinOp::And, right) => {
                // Short-circuit `&&`: skip `right` when `left` is false.
                let t_res = b.new_temp(Ty::Bool);
                let l_end = b.new_label();
                b.emit(Quad::assign(t_res.clone(), Operand::Bool(false)));
                if let Some(lv) = self.gen_expr(b, left, true) {
                    b.emit(Quad::if_false(lv, l_end));
                }
                if let Some(rv) = self.gen_expr(b, right, true) {
                    b.emit(Quad::assign(t_res.clone(), rv));
                }
                b.emit(Quad::label(l_end));
                Some(t_res)
            }
            Expr::Binary(left, BinOp::Or, right) => {
                // Short-circuit `||`: skip `right` when `left` is true.
                let t_res = b.new_temp(Ty::Bool);
                let l_end = b.new_label();
                b.emit(Quad::assign(t_res.clone(), Operand::Bool(true)));
                if let Some(lv) = self.gen_expr(b, left, true) {
                    b.emit(Quad::if_true(lv, l_end));
                }
                if let Some(rv) = self.gen_expr(b, right, true) {
                    b.emit(Quad::assign(t_res.clone(), rv));
                }
                b.emit(Quad::label(l_end));
                Some(t_res)
            }
            Expr::Binary(left, op, right) => {
                let lv = self.gen_expr(b, left, true)?;
                let rv = self.gen_expr(b, right, true)?;
                let (tac_op, res_ty) = match op {
                    BinOp::Add => (TacOp::Add, Ty::Int),
                    BinOp::Sub => (TacOp::Sub, Ty::Int),
                    BinOp::Mul => (TacOp::Mul, Ty::Int),
                    BinOp::Div => (TacOp::Div, Ty::Int),
                    BinOp::Rem => (TacOp::Rem, Ty::Int),
                    BinOp::Eq => (TacOp::Eq, Ty::Bool),
                    BinOp::Ne => (TacOp::Ne, Ty::Bool),
                    BinOp::Lt => (TacOp::Lt, Ty::Bool),
                    BinOp::Le => (TacOp::Le, Ty::Bool),
                    BinOp::Gt => (TacOp::Gt, Ty::Bool),
                    BinOp::Ge => (TacOp::Ge, Ty::Bool),
                    BinOp::And | BinOp::Or => unreachable!(),
                };
                let t = b.new_temp(res_ty);
                b.emit(Quad::binary(tac_op, t.clone(), lv, rv));
                Some(t)
            }
            Expr::Block(block) => self.gen_block(b, block, need_value),
            Expr::If(cond, then_b, else_opt) => {
                self.gen_if(b, cond, then_b, else_opt.as_deref(), need_value)
            }
            Expr::Call(callee, args) => self.gen_call(b, callee, args),
            Expr::Return(opt_expr) => {
                let val = opt_expr.as_deref().and_then(|e| self.gen_expr(b, e, true));
                b.emit(Quad::ret(val));
                None
            }
            // Ranges are lowered directly inside `Stmt::For`; structs/arrays deferred past v1.
            Expr::Range(_, _)
            | Expr::SelfValue(_)
            | Expr::Field(_, _)
            | Expr::Index(_, _)
            | Expr::Array(_)
            | Expr::FieldInits(_) => None,
        }
    }

    fn gen_if(
        &mut self,
        b: &mut FnBuilder,
        cond: &Expr,
        then_b: &Expr,
        else_opt: Option<&Expr>,
        need_value: bool,
    ) -> Option<Operand> {
        match else_opt {
            Some(else_b) => {
                let res_ty = if need_value {
                    self.infer_if_ty(then_b, else_b)
                } else {
                    Ty::Void
                };
                let t_res = if need_value && !matches!(res_ty, Ty::Void | Ty::Never | Ty::Err) {
                    Some(b.new_temp(res_ty))
                } else {
                    None
                };

                let l_else = b.new_label();
                let l_end = b.new_label();
                if let Some(c) = self.gen_expr(b, cond, true) {
                    b.emit(Quad::if_false(c, l_else));
                }

                let tv = self.gen_expr(b, then_b, t_res.is_some());
                if let (Some(res), Some(v)) = (&t_res, tv) {
                    b.emit(Quad::assign(res.clone(), v));
                }
                b.emit(Quad::goto(l_end));

                b.emit(Quad::label(l_else));
                let ev = self.gen_expr(b, else_b, t_res.is_some());
                if let (Some(res), Some(v)) = (&t_res, ev) {
                    b.emit(Quad::assign(res.clone(), v));
                }

                b.emit(Quad::label(l_end));
                t_res
            }
            None if !need_value => {
                let l_end = b.new_label();
                if let Some(c) = self.gen_expr(b, cond, true) {
                    b.emit(Quad::if_false(c, l_end));
                }
                self.gen_expr(b, then_b, false);
                b.emit(Quad::label(l_end));
                None
            }
            None => {
                // `if` without `else` used as a value has type `bool`, defaulting to `false`.
                let t_res = b.new_temp(Ty::Bool);
                let l_end = b.new_label();
                b.emit(Quad::assign(t_res.clone(), Operand::Bool(false)));
                if let Some(c) = self.gen_expr(b, cond, true) {
                    b.emit(Quad::if_false(c, l_end));
                }
                if let Some(tv) = self.gen_expr(b, then_b, true) {
                    b.emit(Quad::assign(t_res.clone(), tv));
                }
                b.emit(Quad::label(l_end));
                Some(t_res)
            }
        }
    }

    fn gen_call(&mut self, b: &mut FnBuilder, callee: &Expr, args: &[Expr]) -> Option<Operand> {
        let Expr::Path(path) = callee else {
            return None;
        };
        match self.resolver.results.get(&path.pos).copied() {
            Some(Res::Builtin(Builtin::Print)) => {
                if let Some(arg) = args.first() {
                    if let Some(val) = self.gen_expr(b, arg, true) {
                        b.emit(Quad::print(val));
                    }
                }
                None
            }
            Some(Res::Item(def_id)) => {
                // Evaluate ALL arguments before emitting `Param` so nested calls
                // such as `f(g(1), h(2))` keep each call's params contiguous.
                let mut evaluated = Vec::with_capacity(args.len());
                for arg in args {
                    if let Some(v) = self.gen_expr(b, arg, true) {
                        evaluated.push(v);
                    }
                }
                for v in &evaluated {
                    b.emit(Quad::param(v.clone()));
                }
                let fn_name = self
                    .fn_names
                    .get(&def_id)
                    .cloned()
                    .unwrap_or_else(|| path.segments.join("::"));
                let ret_ty = self
                    .checker
                    .fn_sigs
                    .get(&def_id)
                    .map(|s| s.ret.clone())
                    .unwrap_or(Ty::Void);
                let dest = if ret_ty == Ty::Void {
                    None
                } else {
                    Some(b.new_temp(ret_ty))
                };
                b.emit(Quad::call(fn_name, evaluated.len(), dest.clone()));
                dest
            }
            _ => None,
        }
    }

    fn resolve_place_var(&self, b: &FnBuilder, target: &Expr) -> Option<Operand> {
        match target {
            Expr::Path(path) => self.resolve_path_operand(b, path.pos),
            _ => None,
        }
    }

    fn resolve_path_operand(&self, b: &FnBuilder, use_span: Span) -> Option<Operand> {
        match self.resolver.results.get(&use_span).copied() {
            Some(Res::Local(decl_span)) => b.local_names.get(&decl_span).cloned().map(Operand::Var),
            Some(Res::Item(def_id)) => self.global_names.get(&def_id).cloned().map(Operand::Var),
            _ => None,
        }
    }

    fn operand_ty(&self, b: &FnBuilder, op: &Operand) -> Ty {
        match op {
            Operand::Int(_) => Ty::Int,
            Operand::Bool(_) => Ty::Bool,
            Operand::Str(_) => Ty::Str,
            Operand::Temp(id) => b.temp_types.get(*id).cloned().unwrap_or(Ty::Err),
            Operand::Var(name) => b
                .var_types
                .get(name)
                .cloned()
                .or_else(|| self.globals.iter().find(|(g, _)| g == name).map(|(_, t)| t.clone()))
                .unwrap_or(Ty::Err),
            Operand::Label(_) | Operand::Func(_) => Ty::Void,
        }
    }

    fn infer_if_ty(&self, then_b: &Expr, else_b: &Expr) -> Ty {
        let t = self.infer_expr_ty(then_b);
        if t == Ty::Never {
            self.infer_expr_ty(else_b)
        } else {
            t
        }
    }

    fn infer_expr_ty(&self, expr: &Expr) -> Ty {
        match expr {
            Expr::Lit(Literal::Int(_)) | Expr::Unary(UnOp::Neg, _) => Ty::Int,
            Expr::Lit(Literal::Bool(_)) | Expr::Unary(UnOp::Not, _) => Ty::Bool,
            Expr::Lit(Literal::Str(_)) => Ty::Str,
            Expr::Path(path) => match self.resolver.results.get(&path.pos).copied() {
                Some(Res::Local(s)) => self.checker.local_types.get(&s).cloned().unwrap_or(Ty::Err),
                Some(Res::Item(id)) => self.checker.item_types.get(&id).cloned().unwrap_or(Ty::Err),
                _ => Ty::Err,
            },
            Expr::Binary(_, op, _) => match op {
                BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Rem => Ty::Int,
                _ => Ty::Bool,
            },
            Expr::Range(_, _) => Ty::Range,
            Expr::Return(_) => Ty::Never,
            Expr::Block(block) => match &block.tail {
                Some(tail) => self.infer_expr_ty(tail),
                None => {
                    let diverges = block.stmts.iter().any(|s| match s {
                        Stmt::Semi(e) | Stmt::Expr(e) => self.infer_expr_ty(e) == Ty::Never,
                        _ => false,
                    });
                    if diverges { Ty::Never } else { Ty::Void }
                }
            },
            Expr::If(_, t, Some(e)) => self.infer_if_ty(t, e),
            Expr::If(_, _, None) => Ty::Bool,
            Expr::Call(callee, _) => {
                if let Expr::Path(path) = callee.as_ref() {
                    match self.resolver.results.get(&path.pos).copied() {
                        Some(Res::Builtin(Builtin::Print)) => Ty::Void,
                        Some(Res::Item(id)) => self
                            .checker
                            .fn_sigs
                            .get(&id)
                            .map(|s| s.ret.clone())
                            .unwrap_or(Ty::Void),
                        _ => Ty::Err,
                    }
                } else {
                    Ty::Err
                }
            }
            _ => Ty::Err,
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
        let tree = match result {
            Some(Ok(tree)) => tree,
            _ => panic!("AST build failed"),
        };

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
        assert!(text.contains("t0 = 2 * 3"), "{text}");
        assert!(text.contains("t1 = 1 + t0"), "{text}");
        assert!(text.contains("t2 = -a_0"), "{text}");
        assert!(text.contains("min_i_2 = -2147483648"), "{text}");
        assert!(text.contains("t3 = !true"), "{text}");
        assert_eq!(f.var_types.get("flag_3"), Some(&Ty::Bool));
        assert_eq!(f.operand_ty(&Operand::Var("flag_3".into()), &tac.globals), Ty::Bool);
    }

    #[test]
    fn short_circuit_and_or() {
        let tac = compile_to_tac(
            "fn main() {
                let a: bool = true;
                let b: bool = false;
                let c: bool = a && b;
                let d: bool = a || b;
                print(c);
                print(d);
            }",
        );
        let text = format!("{}", tac.functions[0]);
        assert!(text.contains("t0 = false\n    ifFalse a_0 goto L0"), "{text}");
        assert!(text.contains("t1 = true\n    if a_0 goto L1"), "{text}");
    }

    #[test]
    fn scope_distinct_variable_names() {
        let tac = compile_to_tac(
            "fn main() {
                let x: int = 1;
                {
                    let x: int = 2;
                    print(x);
                }
                print(x);
            }",
        );
        let f = &tac.functions[0];
        let text = format!("{f}");
        assert!(text.contains("x_0 = 1"), "{text}");
        assert!(text.contains("x_1 = 2"), "{text}");
        assert!(text.contains("print x_1\n    print x_0"), "{text}");
        assert_eq!(f.var_types.get("x_0"), Some(&Ty::Int));
        assert_eq!(f.var_types.get("x_1"), Some(&Ty::Int));
    }

    #[test]
    fn single_and_swap_assignment() {
        let tac = compile_to_tac(
            "fn main() {
                let mut a: int = 1;
                let mut b: int = 2;
                a = a + 1;
                a, b = b, a;
                print(a);
                print(b);
            }",
        );
        let text = format!("{}", tac.functions[0]);
        assert!(text.contains("t0 = a_0 + 1\n    a_0 = t0"), "{text}");
        // Swap must snapshot both `b_1` and `a_0` into temporaries before storing.
        assert!(
            text.contains("t1 = b_1\n    t2 = a_0\n    a_0 = t1\n    b_1 = t2"),
            "{text}"
        );
    }

    #[test]
    fn if_else_and_if_without_else() {
        let tac = compile_to_tac(
            "fn pick(c: bool) -> int {
                let x: int = if c { return 0; } else { 1 };
                let b: bool = if c { true };
                if b {
                    print(x);
                }
                x
            }",
        );
        let f = &tac.functions[0];
        let text = format!("{f}");
        // Diverging `then` branch emits `return 0` without assigning `t0`; `else` assigns `t0 = 1`.
        assert!(text.contains("return 0\n    goto L1\nL0:\n    t0 = 1\nL1:"), "{text}");
        // Value-form `if` without `else` initializes bool result temp to `false`.
        assert!(text.contains("t1 = false\n    ifFalse c_0 goto L2\n    t1 = true\nL2:"), "{text}");
        // Non-void function returns tail expression `x_1`.
        assert!(text.contains("return x_1"), "{text}");
    }

    #[test]
    fn loops_for_break_and_continue() {
        let tac = compile_to_tac(
            "fn main() {
                let mut sum: int = 0;
                for i in 0 .. 5 {
                    if i == 2 {
                        continue;
                    }
                    if i == 4 {
                        break;
                    }
                    sum = sum + i;
                }
                print(sum);
            }",
        );
        let text = format!("{}", tac.functions[0]);
        // `L0` = cond, `L1` = step (increment), `L2` = end
        assert!(text.contains("L0:\n    t1 = i_1 < t0\n    ifFalse t1 goto L2"), "{text}");
        // `continue` targets `L1` (step), `break` targets `L2` (end)
        assert!(text.contains("goto L1"), "{text}");
        assert!(text.contains("goto L2"), "{text}");
        assert!(text.contains("L1:\n    t5 = i_1 + 1\n    i_1 = t5\n    goto L0\nL2:"), "{text}");
    }

    #[test]
    fn nested_calls_and_lifted_nested_function() {
        let tac = compile_to_tac(
            "fn add(a: int, b: int) -> int { a + b }
             fn main() {
                fn double(n: int) -> int { n * 2 }
                let res: int = add(double(1), double(2));
                print(res);
            }",
        );
        // Top-level `add`, `main`, plus lifted `main$double_<id>`.
        assert_eq!(tac.functions.len(), 3);
        let main_fn = tac.functions.iter().find(|f| f.name == "main").unwrap();
        let text = format!("{main_fn}");
        // Both `double` calls complete before `add`'s `param` quads are emitted.
        assert!(
            text.contains("param 1\n    t0 = call main$double_")
                && text.contains("param 2\n    t1 = call main$double_")
                && text.contains("param t0\n    param t1\n    t2 = call add, 2"),
            "{text}"
        );
    }

    #[test]
    fn globals_and_textual_export() {
        let tac = compile_to_tac(
            "const BASE: int = 10;
             fn main() {
                print(BASE + 5);
            }",
        );
        let text = format!("{tac}");
        assert!(text.contains("global g_BASE_0: int"), "{text}");
        assert!(text.contains("init:\n    g_BASE_0 = 10"), "{text}");
        assert!(text.contains("t0 = g_BASE_0 + 5\n    print t0\n    return"), "{text}");
    }
}
