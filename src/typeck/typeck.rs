use std::collections::HashMap;

use lrpar::Span;

use crate::ast::ItemKind;
use crate::symbol::{Resolver, SymbolId};

/// Resolved internal type produced by type checking and passed to TAC/codegen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ty {
    Int,
    Bool,
    Str,
    Void,
    Never,
    Range,
    Array(Box<Ty>, u64),
    Err,
}

impl Ty {
    /// Formats this internal type into its human-readable UPL display name.
    pub fn display_name(&self) -> String {
        match self {
            Ty::Int => "int".into(),
            Ty::Bool => "bool".into(),
            Ty::Str => "str".into(),
            Ty::Void => "void".into(),
            Ty::Never => "never".into(),
            Ty::Range => "range".into(),
            Ty::Err => "<error>".into(),
            Ty::Array(el, n) => format!("[{}, {}]", el.display_name(), n),
        }
    }
}

#[derive(Debug, Clone)]
pub struct FnSig {
    pub params: Vec<Ty>,
    pub ret: Ty,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypeError {
    pub span: Span,
    pub message: String,
}

/// How the surrounding context uses an expression's value.
#[derive(Clone, Copy)]
pub(super) enum Expect<'t> {
    Stmt,         // value discarded (Stmt::Semi, Stmt::Expr, void block tail)
    AnyValue,     // value needed, no fixed expected type (print arg, `==` LHS)
    Type(&'t Ty), // value must match this concrete type
}

pub struct TypeChecker<'a> {
    pub(super) resolver: &'a Resolver,

    pub sym_types: HashMap<SymbolId, Ty>,
    pub sym_mut: HashMap<SymbolId, bool>,
    pub fn_sigs: HashMap<SymbolId, FnSig>,
    pub errors: Vec<TypeError>,

    pub(super) current_ret: Option<Ty>,
    pub(super) loop_depth: usize,
}

impl<'a> TypeChecker<'a> {
    /// Creates a new type checker backed by the name-resolution results in `resolver`.
    pub fn new(resolver: &'a Resolver) -> Self {
        Self {
            resolver,
            sym_types: HashMap::new(),
            sym_mut: HashMap::new(),
            fn_sigs: HashMap::new(),
            errors: Vec::new(),
            current_ret: None,
            loop_depth: 0,
        }
    }

    /// Pass 1 collects signatures/types (order-independent); Pass 2 checks bodies.
    pub fn check(&mut self, items: &[ItemKind]) {
        self.collect_items(items);
        for item in items {
            self.check_item(item);
        }
    }

    /// Verifies that a runnable program defines `fn main()` with no parameters and `void` return.
    pub fn check_main(&mut self, items: &[ItemKind]) {
        let main_fn = items.iter().find_map(|item| match item {
            ItemKind::Function(func) if func.name == "main" => Some(func),
            _ => None,
        });
        let Some(func) = main_fn else {
            self.error(Span::new(0, 0), "'main' function not found");
            return;
        };
        let Some(&id) = self.resolver.symbol_by_span.get(&func.span) else { return };
        let Some(sig) = self.fn_sigs.get(&id) else { return };
        let has_params = !sig.params.is_empty();
        let bad_ret = sig.ret != Ty::Void && sig.ret != Ty::Err;
        if has_params {
            self.error(func.span, "'main' function must not take parameters");
        }
        if bad_ret {
            self.error(func.span, "'main' function must not return a value");
        }
    }
}
