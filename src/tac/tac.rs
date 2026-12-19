use std::collections::HashMap;

use crate::ast::ItemKind;
use crate::symbol::{Resolver, SymbolId};
use crate::typeck::{Ty, TypeChecker};

use super::lower::FnBuilder;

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
    /// Returns the infix operator symbol for binary TAC ops, or `None` for non-binary ops.
    pub(super) fn bin_sym(self) -> Option<&'static str> {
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
    /// Constructs a raw quadruple `(op, arg1, arg2, result)`.
    fn new(op: TacOp, arg1: Option<Operand>, arg2: Option<Operand>, result: Option<Operand>) -> Self {
        Self { op, arg1, arg2, result }
    }
    /// Constructs an assignment quadruple (`dest = src`).
    pub fn assign(dest: Operand, src: Operand) -> Self { Self::new(TacOp::Assign, Some(src), None, Some(dest)) }
    /// Constructs a unary operation quadruple (`dest = op src`).
    pub fn unary(op: TacOp, dest: Operand, src: Operand) -> Self { Self::new(op, Some(src), None, Some(dest)) }
    /// Constructs a binary operation quadruple (`dest = l op r`).
    pub fn binary(op: TacOp, dest: Operand, l: Operand, r: Operand) -> Self { Self::new(op, Some(l), Some(r), Some(dest)) }
    /// Constructs a control-flow label marker (`L<id>:`).
    pub fn label(id: LabelId) -> Self { Self::new(TacOp::Label, Some(Operand::Label(id)), None, None) }
    /// Constructs an unconditional jump (`goto L<id>`).
    pub fn goto(id: LabelId) -> Self { Self::new(TacOp::Goto, Some(Operand::Label(id)), None, None) }
    /// Constructs a conditional jump (`ifTrue`/`ifFalse cond goto target`).
    pub fn if_jump(is_true: bool, cond: Operand, target: LabelId) -> Self {
        Self::new(if is_true { TacOp::IfTrue } else { TacOp::IfFalse }, Some(cond), Some(Operand::Label(target)), None)
    }
    /// Constructs a built-in print instruction (`print val`).
    pub fn print(val: Operand) -> Self { Self::new(TacOp::Print, Some(val), None, None) }
    /// Constructs a call-argument push instruction (`param arg`).
    pub fn param(arg: Operand) -> Self { Self::new(TacOp::Param, Some(arg), None, None) }
    /// Constructs a function call instruction (`[dest =] call name, argc`).
    pub fn call(name: String, argc: usize, dest: Option<Operand>) -> Self {
        Self::new(TacOp::Call, Some(Operand::Func(name)), Some(Operand::Int(argc as i32)), dest)
    }
    /// Constructs a return instruction (`return [val]`).
    pub fn ret(val: Option<Operand>) -> Self { Self::new(TacOp::Return, val, None, None) }
}

#[derive(Debug, Clone)]
pub struct TacFunction {
    pub name: String,
    pub params: Vec<(String, Ty)>,
    pub ret_ty: Ty,
    pub var_types: HashMap<String, Ty>,
    pub var_symbols: HashMap<String, SymbolId>,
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
    pub global_symbols: HashMap<String, SymbolId>,
    pub init_quads: Vec<Quad>,
    pub init_temp_types: Vec<Ty>,
    pub functions: Vec<TacFunction>,
}

/// Resolves the `Ty` of any value operand using local var, temp, and global type tables.
pub(super) fn lookup_operand_ty(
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

// ---- AST -> TAC generator ----

pub struct TacGen<'a> {
    pub(super) resolver: &'a Resolver,
    pub(super) checker: &'a TypeChecker<'a>,
    pub(super) global_names: HashMap<SymbolId, String>,
    pub(super) global_symbols: HashMap<String, SymbolId>,
    pub(super) globals: Vec<(String, Ty)>,
    pub(super) fn_names: HashMap<SymbolId, String>,
    pub(super) functions: Vec<TacFunction>,
    pub(super) lifted: Vec<TacFunction>,
}

impl<'a> TacGen<'a> {
    /// Creates a TAC generator using the resolved symbols and checked types from earlier phases.
    pub fn new(resolver: &'a Resolver, checker: &'a TypeChecker<'a>) -> Self {
        Self {
            resolver,
            checker,
            global_names: HashMap::new(),
            global_symbols: HashMap::new(),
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
                ItemKind::Function(func) => {
                    if let Some(&id) = self.resolver.symbol_by_span.get(&func.span) {
                        self.fn_names.insert(id, func.name.clone());
                    }
                }
                ItemKind::Const(l) | ItemKind::Static(l) | ItemKind::Let(l) => {
                    self.register_global(l);
                }
            }
        }

        let mut init = FnBuilder::new("init".into());
        for item in items {
            match item {
                ItemKind::Const(l) | ItemKind::Static(l) | ItemKind::Let(l) => {
                    self.lower_global_init(&mut init, l);
                }
                ItemKind::Function(_) => {}
            }
        }

        for item in items {
            if let ItemKind::Function(func) = item {
                let lowered = self.lower_function(func);
                self.functions.push(lowered);
                self.functions.append(&mut self.lifted);
            }
        }

        TacProgram {
            globals: self.globals,
            global_symbols: self.global_symbols,
            init_quads: init.quads,
            init_temp_types: init.temp_types,
            functions: self.functions,
        }
    }
}
