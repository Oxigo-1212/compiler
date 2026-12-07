use std::collections::HashMap;

use lrpar::Span;

use crate::ast::ItemKind;

pub type SymbolId = usize;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SymbolKind {
    Fn,
    Const,
    Static,
    TopLevelLet,
    Param,
    Local,
}

#[derive(Debug, Clone)]
pub struct Symbol {
    pub id: SymbolId,
    pub name: String,
    pub kind: SymbolKind,
    pub scope: String,
    pub span: Span,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Builtin {
    Print,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Res {
    Symbol(SymbolId),
    Builtin(Builtin),
    Err,
}

/// Name-resolution errors collected during the walk, converted to `CompileError` in `error.rs`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolveError {
    UnresolvedName { name: String, span: Span },
    DuplicateDefinition { name: String, span: Span },
    DuplicateParameter { name: String, span: Span },
}

pub struct Resolver {
    /// Append-only symbol table preserving every declared symbol in source order.
    pub symbols: Vec<Symbol>,
    /// Maps any declaration's `Span` (item, function, parameter, local, or loop var)
    /// to its `SymbolId` in O(1).
    pub symbol_by_span: HashMap<Span, SymbolId>,
    pub(super) global_items: HashMap<String, SymbolId>,
    pub(super) scopes: Vec<Scope>,
    pub(super) next_scope_id: usize,
    pub results: HashMap<Span, Res>,
    pub errors: Vec<ResolveError>,
}

pub(super) struct Scope {
    pub(super) id: String,
    pub(super) locals: HashMap<String, SymbolId>,
    pub(super) items: HashMap<String, SymbolId>,
    pub(super) is_fn_boundary: bool,
}

impl Scope {
    /// Creates an empty lexical scope.
    /// Set `is_fn_boundary = true` on a function's parameter scope so nested
    /// functions cannot capture outer local bindings.
    pub(super) fn new(id: String, is_fn_boundary: bool) -> Self {
        Self {
            id,
            locals: HashMap::new(),
            items: HashMap::new(),
            is_fn_boundary,
        }
    }
}

impl Resolver {
    /// Creates an empty resolver ready to walk a parsed file's top-level items.
    pub fn new() -> Self {
        Self {
            symbols: Vec::new(),
            symbol_by_span: HashMap::new(),
            global_items: HashMap::new(),
            scopes: Vec::new(),
            next_scope_id: 1,
            results: HashMap::new(),
            errors: Vec::new(),
        }
    }

    /// Runs two-pass name resolution over a single file's top-level items:
    /// 1. Collect all top-level item declarations into `global_items` (order-independent).
    /// 2. Walk every item's initializers and function bodies to link uses.
    pub fn resolve(&mut self, items: &[ItemKind]) {
        self.collect_items(items);
        for item in items {
            self.resolve_item(item);
        }
    }
}
