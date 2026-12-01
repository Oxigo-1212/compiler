use std::collections::HashMap;

use lrpar::Span;

use crate::{ast::{Block, Expr, Function, ItemKind, SelfParam, Stmt, Type}, error::CompileError};

type DefId = usize;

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
    Value
}

struct Def {
    id: DefId,
    def_kind: DefKind,
    span: Span
}

enum Res {
    Local(Span),
    Item(DefId),
    Err
}

/// Name-resolution errors collected during the walk.
/// Kept local to `symbol.rs` until `error.rs` adds a `CompileError` variant.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ResolveError {
    UnresolvedName { name: String, span: Span },
    DuplicateDefinition { name: String, span: Span },
    DuplicateParameter { name: String, span: Span },
}
struct Resolver {
    defs: Vec<Def>,
    global_items: HashMap<(String, Namespace), DefId>,
    scopes: Vec<Scope>,
    results: HashMap<Span, Res>,
    // TODO: switch to `Vec<CompileError>` once `error.rs` adds a resolution variant.
    errors: Vec<ResolveError>,
}

struct Scope {
    locals: HashMap<String, Span>,
    items: HashMap<(String, Namespace), DefId>,
    is_fn_boundary: bool
}

//TODO: implementation for scope, move some methods to Scope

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

    fn has_local(&self, name: &str) -> bool {
        self.locals.contains_key(name)
    }

    fn insert_local(&mut self, name: String, span: Span) {
        self.locals.insert(name, span);
    }

    fn has_item(&self, name: &str, ns: Namespace) -> bool {
        self.items.contains_key(&(name.to_string(), ns))
    }

    fn insert_item(&mut self, name: String, ns: Namespace, id: DefId) {
        self.items.insert((name, ns), id);
    }

    /// Looks up `name` in this single scope.
    /// Checks `locals` before `items`, skipping `locals` in `Namespace::Type`
    /// or after a function boundary (`allow_locals == false`).
    fn lookup(&self, name: &str, ns: Namespace, allow_locals: bool) -> Option<Res> {
        if ns == Namespace::Value && allow_locals {
            if let Some(&span) = self.locals.get(name) {
                return Some(Res::Local(span));
            }
        }
        self.items.get(&(name.to_string(), ns)).copied().map(Res::Item)
    }
}

impl Resolver {
    /// Creates an empty resolver ready to walk a parsed file's top-level items.
    fn new() -> Self {
        Self {
            defs: Vec::new(),
            global_items: HashMap::new(),
            scopes: Vec::new(),
            results: HashMap::new(),
            errors: Vec::new(),
        }
    }

    /// Runs two-pass name resolution over a single file's top-level items (Half 1):
    /// 1. Collect all top-level item declarations into `global_items` (order-independent).
    /// 2. Walk every item's types, initializers, and function bodies to link uses.
    fn resolve(&mut self, items: &[ItemKind]) {
        self.collect_items(items);
        for item in items {
            self.resolve_item(item);
        }
    }

    // ---- Error, def, and scope helpers ----

    /// Single funnel for recording resolution errors so switching to `CompileError`
    /// later only requires updating this method and the `errors` field type.
    fn record_error(&mut self, err: ResolveError) {
        self.errors.push(err);
    }

    /// Allocates a new `DefId` in `defs` and returns its index.
    fn alloc_def(&mut self, def_kind: DefKind, span: Span) -> DefId {
        let id = self.defs.len();
        self.defs.push(Def { id, def_kind, span });
        id
    }

    fn push_scope(&mut self, is_fn_boundary: bool) {
        self.scopes.push(Scope::new(is_fn_boundary));
    }

    fn pop_scope(&mut self) {
        self.scopes.pop();
    }

    fn current_scope(&self) -> &Scope {
        self.scopes.last().expect("no active scope")
    }

    fn current_scope_mut(&mut self) -> &mut Scope {
        self.scopes.last_mut().expect("no active scope")
    }

    /// Binds a local name (`let`, parameter, `for` var, `self`) in the innermost scope.
    /// Overwriting an existing local in the same scope implements shadowing.
    fn declare_local(&mut self, name: String, span: Span) {
        self.current_scope_mut().insert_local(name, span);
    }

    /// Registers a top-level item in `global_items`, recording an error on duplicate
    /// `(name, ns)` pairs. Items in different namespaces (`struct P` vs `fn P`) coexist.
    fn register_global(&mut self, name: String, ns: Namespace, def_kind: DefKind, span: Span) {
        let key = (name.clone(), ns);
        if self.global_items.contains_key(&key) {
            self.record_error(ResolveError::DuplicateDefinition { name, span });
            return;
        }
        let id = self.alloc_def(def_kind, span);
        self.global_items.insert(key, id);
    }

    /// Registers a nested item (nested `fn`) in the innermost block's `items` map.
    /// Kept separate from `locals` so nested functions stay visible across `fn`
    /// boundaries even if a later `let` shadows the same name.
    fn register_block_item(&mut self, name: String, ns: Namespace, def_kind: DefKind, span: Span) {
        if self.current_scope().has_item(&name, ns) {
            self.record_error(ResolveError::DuplicateDefinition { name, span });
            return;
        }
        let id = self.alloc_def(def_kind, span);
        self.current_scope_mut().insert_item(name, ns, id);
    }

    // ---- Core lookup ----

    /// Resolves a single-segment `name` in namespace `ns` by walking the scope stack
    /// top-to-bottom, then falling back to `global_items`.
    ///
    /// Boundary rule: once lookup passes a scope with `is_fn_boundary == true`,
    /// all outer `locals` are skipped and only `items` / `global_items` are checked.
    fn lookup(&self, name: &str, ns: Namespace) -> Option<Res> {
        let mut crossed_fn_boundary = false;

        for scope in self.scopes.iter().rev() {
            if let Some(res) = scope.lookup(name, ns, !crossed_fn_boundary) {
                return Some(res);
            }
            if scope.is_fn_boundary {
                crossed_fn_boundary = true;
            }
        }

        self.global_items
            .get(&(name.to_string(), ns))
            .copied()
            .map(Res::Item)
    }

    /// Looks up `name` and stores the link at `use_span` in `results`.
    /// On failure, records `Res::Err`, logs an error, and keeps walking so one run
    /// reports every unresolved name.
    fn resolve_name(&mut self, name: &str, use_span: Span, ns: Namespace) {
        match self.lookup(name, ns) {
            Some(res) => {
                self.results.insert(use_span, res);
            }
            None => {
                self.results.insert(use_span, Res::Err);
                self.record_error(ResolveError::UnresolvedName {
                    name: name.to_string(),
                    span: use_span,
                });
            }
        }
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
        self.push_scope(true);

        if let SelfParam::Value(span) = func.self_param {
            self.declare_local("self".to_string(), span);
        }

        for param in &func.parameters {
            self.resolve_type(&param.return_type);
            if self.current_scope().has_local(&param.name) {
                self.record_error(ResolveError::DuplicateParameter {
                    name: param.name.clone(),
                    span: param.span,
                });
            } else {
                self.declare_local(param.name.clone(), param.span);
            }
        }

        if let Some(ret_ty) = &func.return_type {
            self.resolve_type(ret_ty);
        }

        self.resolve_block(&func.body);
        self.pop_scope();
    }

    /// Resolves a `{ ... }` block:
    /// 1. Push a non-boundary scope.
    /// 2. Pre-pass: register nested `Stmt::Item` names before walking any bodies
    ///    so nested functions can call themselves and sibling nested functions.
    /// 3. Walk statements in source order, then the optional tail expression.
    /// 4. Pop the scope.
    fn resolve_block(&mut self, block: &Block) {
        self.push_scope(false);

        for stmt in &block.stmts {
            if let Stmt::Item(ItemKind::Function(v)) = stmt {
                self.register_block_item(v.node.name.clone(), Namespace::Value, DefKind::Fn, v.node.span);
            }
        }

        for stmt in &block.stmts {
            self.resolve_stmt(stmt);
        }

        if let Some(tail) = &block.tail {
            self.resolve_expr(tail);
        }

        self.pop_scope();
    }

    /// Resolves a single statement inside a block.
    fn resolve_stmt(&mut self, stmt: &Stmt) {
        match stmt {
            Stmt::Declaration(l) => {
                // Resolve type and initializer BEFORE declaring `l.name` so
                // `let x: int = x;` resolves the RHS `x` to the outer binding.
                self.resolve_type(&l.tpe);
                self.resolve_expr(&l.value);
                self.declare_local(l.name.clone(), l.span);
            }
            Stmt::For(var, span, iter, body) => {
                // Resolve the iterable in the outer scope before binding `var`.
                self.resolve_expr(iter);
                self.push_scope(false);
                self.declare_local(var.clone(), *span);
                self.resolve_expr(body);
                self.pop_scope();
            }
            Stmt::While(cond, body) => {
                self.resolve_expr(cond);
                self.resolve_expr(body);
            }
            Stmt::Loop(body) => self.resolve_expr(body),
            // Already registered during the block pre-pass; now walk its body.
            Stmt::Item(item) => self.resolve_item(item),
            Stmt::Semi(e) | Stmt::Expr(e) => self.resolve_expr(e),
            Stmt::Assign(targets, values) => {
                for target in targets {
                    self.resolve_expr(target);
                }
                for value in values {
                    self.resolve_expr(value);
                }
            }
            Stmt::Break | Stmt::Continue | Stmt::Empty => {}
        }
    }

    /// Resolves names inside an expression in source order.
    fn resolve_expr(&mut self, expr: &Expr) {
        match expr {
            Expr::Path(path) => {
                // Half 1: single-segment lookup; multi-segment paths are handled in Half 2.
                if let Some(first) = path.segments.first() {
                    self.resolve_name(first, path.pos, Namespace::Value);
                }
            }
            Expr::SelfValue(span) => self.resolve_name("self", *span, Namespace::Value),
            // Resolve the base only; field/method lookup depends on types (type checking).
            Expr::Field(base, _field) => self.resolve_expr(base),
            Expr::FieldInits(inits) => {
                for init in inits {
                    self.resolve_expr(&init.value);
                }
            }
            Expr::Array(elems) => {
                for elem in elems {
                    self.resolve_expr(elem);
                }
            }
            Expr::Call(callee, args) => {
                self.resolve_expr(callee);
                for arg in args {
                    self.resolve_expr(arg);
                }
            }
            Expr::Index(arr, idx) => {
                self.resolve_expr(arr);
                self.resolve_expr(idx);
            }
            Expr::Unary(_, operand) => self.resolve_expr(operand),
            Expr::Binary(left, _, right) | Expr::Range(left, right) => {
                self.resolve_expr(left);
                self.resolve_expr(right);
            }
            Expr::Return(opt_expr) => {
                if let Some(e) = opt_expr {
                    self.resolve_expr(e);
                }
            }
            Expr::If(cond, then_branch, else_branch) => {
                self.resolve_expr(cond);
                self.resolve_expr(then_branch);
                if let Some(eb) = else_branch {
                    self.resolve_expr(eb);
                }
            }
            Expr::Block(block) => self.resolve_block(block),
            Expr::Lit(_) => {}
        }
    }

    /// Resolves user-defined type names (`Type::Name`) in `Namespace::Type`.
    fn resolve_type(&mut self, ty: &Type) {
        match ty {
            Type::Name(path) => {
                if let Some(first) = path.segments.first() {
                    self.resolve_name(first, path.pos, Namespace::Type);
                }
            }
            Type::Array(elem, _size) => self.resolve_type(elem),
            Type::Int32 | Type::Bool | Type::Str | Type::Void => {}
        }
    }
}