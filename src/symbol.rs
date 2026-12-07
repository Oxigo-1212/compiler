use std::collections::HashMap;

use lrpar::Span;

use crate::ast::{Block, Expr, ExprKind, Function, ItemKind, SelfParam, Stmt, StmtKind, Type, TypeKind};

pub type DefId = usize;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DefKind {
    Fn,
    Struct,
    Const,
    Static,
    TopLevelLet,
    Use,
    Export,
    Mod,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Namespace {
    Type,
    Value,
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
    global_items: HashMap<(String, Namespace), DefId>,
    scopes: Vec<Scope>,
    pub results: HashMap<Span, Res>,
    pub errors: Vec<ResolveError>,
}

struct Scope {
    locals: HashMap<String, Span>,
    items: HashMap<(String, Namespace), DefId>,
    is_fn_boundary: bool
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

    /// Runs two-pass name resolution over a single file's top-level items (Half 1):
    /// 1. Collect all top-level item declarations into `global_items` (order-independent).
    /// 2. Walk every item's types, initializers, and function bodies to link uses.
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

    /// Registers a top-level item in `global_items`, recording an error on duplicate
    /// `(name, ns)` pairs. Items in different namespaces (`struct P` vs `fn P`) coexist.
    fn register_global(&mut self, name: String, ns: Namespace, def_kind: DefKind, span: Span) {
        let key = (name.clone(), ns);
        if self.global_items.contains_key(&key) {
            self.errors.push(ResolveError::DuplicateDefinition { name, span });
            return;
        }
        let id = self.alloc_def(def_kind, span);
        self.global_items.insert(key, id);
    }

    // ---- Core lookup ----

    /// Looks up `name` in namespace `ns` by walking the scope stack top-to-bottom,
    /// then falling back to `global_items`, and stores the link at `use_span` in `results`.
    ///
    /// Boundary rule: once lookup passes a scope with `is_fn_boundary == true`,
    /// all outer `locals` are skipped and only `items` / `global_items` are checked.
    /// On failure, records `Res::Err`, logs an error, and keeps walking so one run
    /// reports every unresolved name.
    fn resolve_name(&mut self, name: &str, use_span: Span, ns: Namespace) {
        let mut crossed_fn_boundary = false;

        for scope in self.scopes.iter().rev() {
            if ns == Namespace::Value && !crossed_fn_boundary {
                if let Some(&span) = scope.locals.get(name) {
                    self.results.insert(use_span, Res::Local(span));
                    return;
                }
            }
            if let Some(&id) = scope.items.get(&(name.to_string(), ns)) {
                self.results.insert(use_span, Res::Item(id));
                return;
            }
            if scope.is_fn_boundary {
                crossed_fn_boundary = true;
            }
        }

        if let Some(&id) = self.global_items.get(&(name.to_string(), ns)) {
            self.results.insert(use_span, Res::Item(id));
            return;
        }
        
        if ns == Namespace::Value && name == "print" {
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
                ItemKind::Function(v) => {
                    self.register_global(v.node.name.clone(), Namespace::Value, DefKind::Fn, v.node.span);
                }
                ItemKind::Struct(v) => {
                    self.register_global(v.node.id.clone(), Namespace::Type, DefKind::Struct, v.node.span);
                }
                ItemKind::Const(v) => {
                    self.register_global(v.node.name.clone(), Namespace::Value, DefKind::Const, v.node.span);
                }
                ItemKind::Static(v) => {
                    self.register_global(v.node.name.clone(), Namespace::Value, DefKind::Static, v.node.span);
                }
                ItemKind::Let(l) => {
                    self.register_global(l.name.clone(), Namespace::Value, DefKind::TopLevelLet, l.span);
                }
                // `impl` introduces no name of its own.
                ItemKind::Impl(_) => {}
                // Deferred to Half 2 (multi-file modules, imports, re-exports).
                ItemKind::Use(_, _) | ItemKind::Export(_, _) | ItemKind::Mod(_) => {}
            }
        }
    }

    // ---- Pass 2: AST walk ----

    /// Resolves names inside an item's signatures, field types, initializers, or bodies.
    fn resolve_item(&mut self, item: &ItemKind) {
        match item {
            ItemKind::Function(v) => self.resolve_function(&v.node),
            ItemKind::Struct(v) => {
                for field in &v.node.field {
                    self.resolve_type(&field.node.field_type);
                }
            }
            ItemKind::Impl(imp) => {
                // `Impl` in `ast.rs` has no `Span` for `imp.id` yet, so linking `impl Q`
                // to `struct Q` waits until `Impl` gains a span / Half 2.
                for method in &imp.methods {
                    self.resolve_function(&method.node);
                }
            }
            ItemKind::Const(v) | ItemKind::Static(v) => {
                self.resolve_type(&v.node.tpe);
                self.resolve_expr(&v.node.value);
            }
            ItemKind::Let(l) => {
                self.resolve_type(&l.tpe);
                self.resolve_expr(&l.value);
            }
            ItemKind::Use(_, _) | ItemKind::Export(_, _) | ItemKind::Mod(_) => {}
        }
    }

    /// Resolves a function (top-level, nested, or `impl` method).
    /// Pushes a parameter scope with `is_fn_boundary = true`, declares `self` (if present)
    /// and each parameter (erroring on duplicate parameter names), then walks the body.
    fn resolve_function(&mut self, func: &Function) {
        self.scopes.push(Scope::new(true));

        if let SelfParam::Value(span) = func.self_param {
            self.current_scope_mut().locals.insert("self".to_string(), span);
        }

        for param in &func.parameters {
            self.resolve_type(&param.return_type);
            if self.current_scope_mut().locals.contains_key(&param.name) {
                self.errors.push(ResolveError::DuplicateParameter {
                    name: param.name.clone(),
                    span: param.span,
                });
            } else {
                self.current_scope_mut().locals.insert(param.name.clone(), param.span);
            }
        }

        if let Some(ret_ty) = &func.return_type {
            self.resolve_type(ret_ty);
        }

        self.resolve_block(&func.body);
        self.scopes.pop();
    }

    /// Resolves a `{ ... }` block:
    /// 1. Push a non-boundary scope.
    /// 2. Pre-pass: register nested `Stmt::Item` names before walking any bodies
    ///    so nested functions can call themselves and sibling nested functions.
    /// 3. Walk statements in source order, then the optional tail expression.
    /// 4. Pop the scope.
    fn resolve_block(&mut self, block: &Block) {
        self.scopes.push(Scope::new(false));

        for stmt in &block.stmts {
            if let StmtKind::Item(ItemKind::Function(v)) = &stmt.kind {
                let name = v.node.name.clone();
                let span = v.node.span;
                let key = (name.clone(), Namespace::Value);
                if self.current_scope_mut().items.contains_key(&key) {
                    self.errors.push(ResolveError::DuplicateDefinition { name, span });
                } else {
                    let id = self.alloc_def(DefKind::Fn, span);
                    self.current_scope_mut().items.insert(key, id);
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
                // Resolve type and initializer BEFORE declaring `l.name` so
                // `let x: int = x;` resolves the RHS `x` to the outer binding.
                self.resolve_type(&l.tpe);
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
            ExprKind::Path(path) => {
                // Half 1: single-segment lookup; multi-segment paths are handled in Half 2.
                if let Some(first) = path.segments.first() {
                    self.resolve_name(first, path.pos, Namespace::Value);
                }
            }
            ExprKind::SelfValue(span) => self.resolve_name("self", *span, Namespace::Value),
            // Resolve the base only; field/method lookup depends on types (type checking).
            ExprKind::Field(base, _field) => self.resolve_expr(base),
            ExprKind::FieldInits(inits) => {
                for init in inits {
                    self.resolve_expr(&init.value);
                }
            }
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

    /// Resolves user-defined type names (`TypeKind::Name`) in `Namespace::Type`.
    fn resolve_type(&mut self, ty: &Type) {
        match &ty.kind {
            TypeKind::Name(path) => {
                if let Some(first) = path.segments.first() {
                    self.resolve_name(first, path.pos, Namespace::Type);
                }
            }
            TypeKind::Array(elem, _size) => self.resolve_type(elem),
            TypeKind::Int32 | TypeKind::Bool | TypeKind::Str | TypeKind::Void => {}
        }
    }
}
