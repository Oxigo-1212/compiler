use lrpar::Span;

use crate::ast::{Block, Expr, ExprKind, Function, ItemKind, Stmt, StmtKind};

use super::{Builtin, Res, ResolveError, Resolver, Scope, Symbol, SymbolId, SymbolKind};

impl Resolver {
    // ---- Symbol and scope helpers ----

    /// Appends a new `Symbol` to `symbols` and returns its `SymbolId`.
    fn alloc_symbol(&mut self, name: String, kind: SymbolKind, scope: String, span: Span) -> SymbolId {
        let id = self.symbols.len();
        self.symbols.push(Symbol { id, name, kind, scope, span });
        self.symbol_by_span.insert(span, id);
        id
    }

    /// Pushes a new lexical scope with a unique `"S<n>"` identifier onto `scopes`.
    fn push_scope(&mut self, is_fn_boundary: bool) {
        let id = format!("S{}", self.next_scope_id);
        self.next_scope_id += 1;
        self.scopes.push(Scope::new(id, is_fn_boundary));
    }

    /// Returns the identifier (e.g. `"S1"`) of the innermost active lexical scope.
    fn current_scope_id(&self) -> String {
        self.scopes.last().expect("no active scope").id.clone()
    }

    /// Returns a mutable reference to the innermost active lexical scope.
    fn current_scope_mut(&mut self) -> &mut Scope {
        self.scopes.last_mut().expect("no active scope")
    }

    /// Registers a top-level item in `global_items` under scope `"S0"`, recording an error on duplicates.
    fn register_global(&mut self, name: String, kind: SymbolKind, span: Span) {
        if self.global_items.contains_key(&name) {
            self.errors.push(ResolveError::DuplicateDefinition { name, span });
            return;
        }
        let id = self.alloc_symbol(name.clone(), kind, "S0".to_string(), span);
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
                if let Some(&id) = scope.locals.get(name) {
                    self.results.insert(use_span, Res::Symbol(id));
                    return;
                }
            }
            if let Some(&id) = scope.items.get(name) {
                self.results.insert(use_span, Res::Symbol(id));
                return;
            }
            if scope.is_fn_boundary {
                crossed_fn_boundary = true;
            }
        }

        if let Some(&id) = self.global_items.get(name) {
            self.results.insert(use_span, Res::Symbol(id));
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

    /// Populates `global_items` and `symbols` for every top-level item before walking bodies.
    pub(super) fn collect_items(&mut self, items: &[ItemKind]) {
        for item in items {
            match item {
                ItemKind::Function(func) => {
                    self.register_global(func.name.clone(), SymbolKind::Fn, func.span);
                }
                ItemKind::Const(l) => {
                    self.register_global(l.name.clone(), SymbolKind::Const, l.span);
                }
                ItemKind::Static(l) => {
                    self.register_global(l.name.clone(), SymbolKind::Static, l.span);
                }
                ItemKind::Let(l) => {
                    self.register_global(l.name.clone(), SymbolKind::TopLevelLet, l.span);
                }
            }
        }
    }

    // ---- Pass 2: AST walk ----

    /// Resolves names inside an item's initializer or function body.
    pub(super) fn resolve_item(&mut self, item: &ItemKind) {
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
        self.push_scope(true);
        let scope_id = self.current_scope_id();

        for param in &func.parameters {
            if self.current_scope_mut().locals.contains_key(&param.name) {
                self.errors.push(ResolveError::DuplicateParameter {
                    name: param.name.clone(),
                    span: param.span,
                });
            } else {
                let id = self.alloc_symbol(
                    param.name.clone(),
                    SymbolKind::Param,
                    scope_id.clone(),
                    param.span,
                );
                self.current_scope_mut().locals.insert(param.name.clone(), id);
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
        self.push_scope(false);
        let scope_id = self.current_scope_id();

        for stmt in &block.stmts {
            if let StmtKind::Item(ItemKind::Function(func)) = &stmt.kind {
                let name = func.name.clone();
                let span = func.span;
                if self.current_scope_mut().items.contains_key(&name) {
                    self.errors.push(ResolveError::DuplicateDefinition { name, span });
                } else {
                    let id = self.alloc_symbol(name.clone(), SymbolKind::Fn, scope_id.clone(), span);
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
                    let scope_id = self.current_scope_id();
                    let id = self.alloc_symbol(l.name.clone(), SymbolKind::Local, scope_id, l.span);
                    self.current_scope_mut().locals.insert(l.name.clone(), id);
                }
            }
            StmtKind::For(var, span, iter, body) => {
                // Resolve the iterable in the outer scope before binding `var`.
                self.resolve_expr(iter);
                self.push_scope(false);
                let scope_id = self.current_scope_id();
                let id = self.alloc_symbol(var.clone(), SymbolKind::Local, scope_id, *span);
                self.current_scope_mut().locals.insert(var.clone(), id);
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
