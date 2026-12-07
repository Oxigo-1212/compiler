use std::collections::HashMap;

use lrpar::Span;

use crate::ast::{Block, Expr, ExprKind, Function, ItemKind, Stmt, StmtKind};

pub type DefId = usize;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DefKind {
    Fn,
    Const,
    Static,
    TopLevelLet,
}

#[derive(Debug)]
pub struct Def {
    pub def_kind: DefKind,
    pub span: Span,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Builtin {
    Print,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Res {
    Local(Span),
    Item(DefId),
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
    pub defs: Vec<Def>,
    /// Maps an item declaration's `Span` (top-level or nested) to its `DefId`
    /// so later passes (`typeck`, `tac`) can look up any item's `DefId` in O(1).
    pub def_by_span: HashMap<Span, DefId>,
    global_items: HashMap<String, DefId>,
    scopes: Vec<Scope>,
    pub results: HashMap<Span, Res>,
    pub errors: Vec<ResolveError>,
}

struct Scope {
    locals: HashMap<String, Span>,
    items: HashMap<String, DefId>,
    is_fn_boundary: bool,
}

impl Scope {
    /// Creates an empty lexical scope.
    /// Set `is_fn_boundary = true` on a function's parameter scope so nested
    /// functions cannot capture outer local bindings.
    fn new(is_fn_boundary: bool) -> Self {
        Self {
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
            defs: Vec::new(),
            def_by_span: HashMap::new(),
            global_items: HashMap::new(),
            scopes: Vec::new(),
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

    // ---- Def and scope helpers ----

    /// Allocates a new `DefId` in `defs` and returns its index.
    fn alloc_def(&mut self, def_kind: DefKind, span: Span) -> DefId {
        let id = self.defs.len();
        self.defs.push(Def { def_kind, span });
        self.def_by_span.insert(span, id);
        id
    }

    fn current_scope_mut(&mut self) -> &mut Scope {
        self.scopes.last_mut().expect("no active scope")
    }

    /// Registers a top-level item in `global_items`, recording an error on duplicate names.
    fn register_global(&mut self, name: String, def_kind: DefKind, span: Span) {
        if self.global_items.contains_key(&name) {
            self.errors.push(ResolveError::DuplicateDefinition { name, span });
            return;
        }
        let id = self.alloc_def(def_kind, span);
        self.global_items.insert(name, id);
    }

    // ---- Core lookup ----

    /// Looks up `name` by walking the scope stack top-to-bottom, then falling back
    /// to `global_items` and built-ins, and stores the link at `use_span` in `results`.
    ///
    /// Boundary rule: once lookup passes a scope with `is_fn_boundary == true`,
    /// all outer `locals` are skipped and only `items` / `global_items` are checked.
    /// On failure, records `Res::Err`, logs an error, and keeps walking so one run
    /// reports every unresolved name.
    fn resolve_name(&mut self, name: &str, use_span: Span) {
        let mut crossed_fn_boundary = false;

        for scope in self.scopes.iter().rev() {
            if !crossed_fn_boundary {
                if let Some(&span) = scope.locals.get(name) {
                    self.results.insert(use_span, Res::Local(span));
                    return;
                }
            }
            if let Some(&id) = scope.items.get(name) {
                self.results.insert(use_span, Res::Item(id));
                return;
            }
            if scope.is_fn_boundary {
                crossed_fn_boundary = true;
            }
        }

        if let Some(&id) = self.global_items.get(name) {
            self.results.insert(use_span, Res::Item(id));
            return;
        }

        if name == "print" {
            self.results.insert(use_span, Res::Builtin(Builtin::Print));
            return;
        }

        self.results.insert(use_span, Res::Err);
        self.errors.push(ResolveError::UnresolvedName {
            name: name.to_string(),
            span: use_span,
        });
    }

    // ---- Pass 1: top-level item collection ----

    /// Populates `global_items` and `defs` for every top-level item before walking bodies.
    fn collect_items(&mut self, items: &[ItemKind]) {
        for item in items {
            match item {
                ItemKind::Function(func) => {
                    self.register_global(func.name.clone(), DefKind::Fn, func.span);
                }
                ItemKind::Const(l) => {
                    self.register_global(l.name.clone(), DefKind::Const, l.span);
                }
                ItemKind::Static(l) => {
                    self.register_global(l.name.clone(), DefKind::Static, l.span);
                }
                ItemKind::Let(l) => {
                    self.register_global(l.name.clone(), DefKind::TopLevelLet, l.span);
                }
            }
        }
    }

    // ---- Pass 2: AST walk ----

    /// Resolves names inside an item's initializer or function body.
    fn resolve_item(&mut self, item: &ItemKind) {
        match item {
            ItemKind::Function(func) => self.resolve_function(func),
            ItemKind::Const(l) | ItemKind::Static(l) | ItemKind::Let(l) => {
                self.resolve_expr(&l.value);
            }
        }
    }

    /// Resolves a function (top-level or nested).
    /// Pushes a parameter scope with `is_fn_boundary = true`, declares each parameter
    /// (erroring on duplicate parameter names), then walks the body.
    fn resolve_function(&mut self, func: &Function) {
        self.scopes.push(Scope::new(true));

        for param in &func.parameters {
            if self.current_scope_mut().locals.contains_key(&param.name) {
                self.errors.push(ResolveError::DuplicateParameter {
                    name: param.name.clone(),
                    span: param.span,
                });
            } else {
                self.current_scope_mut().locals.insert(param.name.clone(), param.span);
            }
        }

        self.resolve_block(&func.body);
        self.scopes.pop();
    }

    /// Resolves a `{ ... }` block:
    /// 1. Push a non-boundary scope.
    /// 2. Pre-pass: register nested `StmtKind::Item` names before walking any bodies
    ///    so nested functions can call themselves and sibling nested functions.
    /// 3. Walk statements in source order, then the optional tail expression.
    /// 4. Pop the scope.
    fn resolve_block(&mut self, block: &Block) {
        self.scopes.push(Scope::new(false));

        for stmt in &block.stmts {
            if let StmtKind::Item(ItemKind::Function(func)) = &stmt.kind {
                let name = func.name.clone();
                let span = func.span;
                if self.current_scope_mut().items.contains_key(&name) {
                    self.errors.push(ResolveError::DuplicateDefinition { name, span });
                } else {
                    let id = self.alloc_def(DefKind::Fn, span);
                    self.current_scope_mut().items.insert(name, id);
                }
            }
        }

        for stmt in &block.stmts {
            self.resolve_stmt(stmt);
        }

        if let Some(tail) = &block.tail {
            self.resolve_expr(tail);
        }

        self.scopes.pop();
    }

    /// Resolves a single statement inside a block.
    fn resolve_stmt(&mut self, stmt: &Stmt) {
        match &stmt.kind {
            StmtKind::Declaration(l) => {
                // Resolve initializer BEFORE declaring `l.name` so
                // `let x: int = x;` resolves the RHS `x` to the outer binding.
                self.resolve_expr(&l.value);
                if self.current_scope_mut().locals.contains_key(&l.name) {
                    self.errors.push(ResolveError::DuplicateDefinition {
                        name: l.name.clone(),
                        span: l.span,
                    });
                } else {
                    self.current_scope_mut().locals.insert(l.name.clone(), l.span);
                }
            }
            StmtKind::For(var, span, iter, body) => {
                // Resolve the iterable in the outer scope before binding `var`.
                self.resolve_expr(iter);
                self.scopes.push(Scope::new(false));
                self.current_scope_mut().locals.insert(var.clone(), *span);
                self.resolve_expr(body);
                self.scopes.pop();
            }
            StmtKind::While(cond, body) => {
                self.resolve_expr(cond);
                self.resolve_expr(body);
            }
            StmtKind::DoWhile(body, cond) => {
                self.resolve_expr(body);
                self.resolve_expr(cond);
            }
            StmtKind::Loop(body) => self.resolve_expr(body),
            // Already registered during the block pre-pass; now walk its body.
            StmtKind::Item(item) => self.resolve_item(item),
            StmtKind::Semi(e) | StmtKind::Expr(e) => self.resolve_expr(e),
            StmtKind::Assign(targets, values) => {
                for target in targets {
                    self.resolve_expr(target);
                }
                for value in values {
                    self.resolve_expr(value);
                }
            }
            StmtKind::Break | StmtKind::Continue | StmtKind::Empty => {}
        }
    }

    /// Resolves names inside an expression in source order.
    fn resolve_expr(&mut self, expr: &Expr) {
        match &expr.kind {
            ExprKind::Ident(name) => self.resolve_name(name, expr.span),
            ExprKind::Array(elems) => {
                for elem in elems {
                    self.resolve_expr(elem);
                }
            }
            ExprKind::Call(callee, args) => {
                self.resolve_expr(callee);
                for arg in args {
                    self.resolve_expr(arg);
                }
            }
            ExprKind::Index(arr, idx) => {
                self.resolve_expr(arr);
                self.resolve_expr(idx);
            }
            ExprKind::Unary(_, operand) => self.resolve_expr(operand),
            ExprKind::Binary(left, _, right) | ExprKind::Range(left, right) => {
                self.resolve_expr(left);
                self.resolve_expr(right);
            }
            ExprKind::Return(opt_expr) => {
                if let Some(e) = opt_expr {
                    self.resolve_expr(e);
                }
            }
            ExprKind::If(cond, then_branch, else_branch) => {
                self.resolve_expr(cond);
                self.resolve_expr(then_branch);
                if let Some(eb) = else_branch {
                    self.resolve_expr(eb);
                }
            }
            ExprKind::Block(block) => self.resolve_block(block),
            ExprKind::Lit(_) => {}
        }
    }
}
