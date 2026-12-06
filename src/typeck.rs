use std::collections::{HashMap, HashSet};

use lrpar::Span;

use crate::ast::{
    BinOp, Block, Expr, Function, ItemKind, Let, Literal, Mut, SelfParam, Stmt, Type, UnOp,
};
use crate::symbol::{Builtin, DefId, DefKind, Res, Resolver};

/// Resolved internal type produced by type checking and passed to TAC/codegen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ty {
    Int,
    Bool,
    Str,
    Void,
    Never,
    Range,
    Struct(DefId),
    Array(Box<Ty>, u64),
    Err,
}

#[derive(Debug, Clone)]
pub struct FnSig {
    pub self_struct: Option<DefId>,
    pub params: Vec<Ty>,
    pub ret: Ty,
}

#[derive(Debug, Clone)]
pub struct StructInfo {
    pub name: String,
    pub fields: HashMap<String, Ty>,
    pub methods: HashMap<String, FnSig>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypeError {
    pub span: Span,
    pub message: String,
}

/// How the surrounding context uses an expression's value.
#[derive(Clone, Copy)]
enum Expect<'t> {
    Stmt,          // value discarded (Stmt::Semi, Stmt::Expr, void block tail)
    AnyValue,      // value needed, no fixed expected type (print arg, `==` LHS)
    Type(&'t Ty),  // value must match this concrete type
}

pub struct TypeChecker<'a> {
    resolver: &'a Resolver,

    pub local_types: HashMap<Span, Ty>,
    pub local_mut: HashMap<Span, bool>,
    pub item_types: HashMap<DefId, Ty>,
    pub item_mut: HashMap<DefId, bool>,
    pub fn_sigs: HashMap<DefId, FnSig>,
    pub structs: HashMap<DefId, StructInfo>,
    pub errors: Vec<TypeError>,

    struct_by_name: HashMap<String, DefId>,
    accepted_methods: HashSet<Span>,
    current_ret: Option<Ty>,
    loop_depth: usize,
    current_span: Span,
}

impl<'a> TypeChecker<'a> {
    // ---- Entry point ----

    pub fn new(resolver: &'a Resolver) -> Self {
        Self {
            resolver,
            local_types: HashMap::new(),
            local_mut: HashMap::new(),
            item_types: HashMap::new(),
            item_mut: HashMap::new(),
            fn_sigs: HashMap::new(),
            structs: HashMap::new(),
            errors: Vec::new(),
            struct_by_name: HashMap::new(),
            accepted_methods: HashSet::new(),
            current_ret: None,
            loop_depth: 0,
            current_span: Span::new(0, 0),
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
            ItemKind::Function(v) if v.node.name == "main" => Some(&v.node),
            _ => None,
        });
        let Some(func) = main_fn else {
            self.error(Span::new(0, 0), "'main' function not found");
            return;
        };
        let Some(&id) = self.resolver.def_by_span.get(&func.span) else { return };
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

    // ---- Pass 1: collect signatures and item types ----

    /// Pass 1: registers struct shells, fields, function/method signatures, and module variable types.
    fn collect_items(&mut self, items: &[ItemKind]) {
        // 1a: struct shells first so structs and impls can appear in any order.
        for item in items {
            if let ItemKind::Struct(v) = item {
                let s = &v.node;
                if let Some(&id) = self.resolver.def_by_span.get(&s.span) {
                    self.struct_by_name.insert(s.id.clone(), id);
                    self.structs.insert(id, StructInfo { name: s.id.clone(), fields: HashMap::new(), methods: HashMap::new() });
                }
            }
        }

        // 1b: struct fields, fn signatures, module variables, and impl methods.
        for item in items {
            match item {
                ItemKind::Struct(v) => {
                    let s = &v.node;
                    let Some(&id) = self.resolver.def_by_span.get(&s.span) else { continue };
                    self.current_span = s.span;
                    let mut fields = HashMap::new();
                    for f in &s.field {
                        let ty = self.lower_type(&f.node.field_type);
                        if fields.insert(f.node.id.clone(), ty).is_some() {
                            self.error(s.span, format!("duplicate field '{}' in struct '{}'", f.node.id, s.id));
                        }
                    }
                    self.structs.get_mut(&id).unwrap().fields = fields;
                }
                ItemKind::Function(v) => {
                    if let Some(&id) = self.resolver.def_by_span.get(&v.node.span) {
                        let sig = self.build_fn_sig(&v.node, None);
                        self.fn_sigs.insert(id, sig);
                    }
                }
                ItemKind::Const(v) => self.collect_global(&v.node, false),
                ItemKind::Static(v) => self.collect_global(&v.node, matches!(v.node.mutability, Mut::Mut)),
                ItemKind::Let(l) => self.collect_global(l, matches!(l.mutability, Mut::Mut)),
                ItemKind::Impl(imp) => {
                    let Some(&struct_id) = self.struct_by_name.get(&imp.id) else {
                        let span = imp.methods.first().map_or(Span::new(0, 0), |m| m.node.span);
                        self.error(span, format!("impl for unknown struct '{}'", imp.id));
                        continue;
                    };
                    for m in &imp.methods {
                        let sig = self.build_fn_sig(&m.node, Some(struct_id));
                        let methods = &mut self.structs.get_mut(&struct_id).unwrap().methods;
                        if methods.contains_key(&m.node.name) {
                            self.error(m.node.span, format!("duplicate method '{}' in impl '{}'", m.node.name, imp.id));
                        } else {
                            methods.insert(m.node.name.clone(), sig);
                            self.accepted_methods.insert(m.node.span);
                        }
                    }
                }
                ItemKind::Use(_, _) | ItemKind::Export(_, _) | ItemKind::Mod(_) => {}
            }
        }
    }

    /// Records a module-level `let`/`const`/`static` variable's type and mutability.
    fn collect_global(&mut self, l: &Let, is_mut: bool) {
        if let Some(&id) = self.resolver.def_by_span.get(&l.span) {
            self.current_span = l.span;
            let ty = self.lower_type(&l.tpe);
            self.item_types.insert(id, ty);
            self.item_mut.insert(id, is_mut);
        }
    }

    /// Lowers a function or method header into an internal `FnSig`.
    fn build_fn_sig(&mut self, func: &Function, impl_struct: Option<DefId>) -> FnSig {
        let prev = std::mem::replace(&mut self.current_span, func.span);
        let self_struct = matches!(func.self_param, SelfParam::Value(_)).then_some(impl_struct).flatten();
        let params = func.parameters.iter().map(|p| {
            self.current_span = p.span;
            self.lower_type(&p.return_type)
        }).collect();
        self.current_span = func.span;
        let ret = func.return_type.as_ref().map_or(Ty::Void, |t| self.lower_type(t));
        self.current_span = prev;
        FnSig { self_struct, params, ret }
    }

    /// Converts a syntax-level AST `Type` into an internal `Ty`, checking struct names and array sizes.
    fn lower_type(&mut self, ty: &Type) -> Ty {
        match ty {
            Type::Int32 => Ty::Int,
            Type::Bool => Ty::Bool,
            Type::Str => Ty::Str,
            Type::Void => Ty::Void,
            Type::Name(path) => match self.resolver.results.get(&path.pos).copied() {
                Some(Res::Item(id)) if self.resolver.defs[id].def_kind == DefKind::Struct => Ty::Struct(id),
                Some(Res::Err) | None => Ty::Err,
                Some(_) => {
                    self.error(path.pos, format!("'{}' is not a type", path.segments.join("::")));
                    Ty::Err
                }
            },
            Type::Array(elem, raw_size) => {
                let elem_ty = self.lower_type(elem);
                match raw_size.parse::<u64>() {
                    Ok(0) => { self.error(self.current_span, "array size must be greater than 0"); Ty::Err }
                    Ok(n) if elem_ty != Ty::Err => Ty::Array(Box::new(elem_ty), n),
                    Ok(_) => Ty::Err,
                    Err(_) => { self.error(self.current_span, format!("array size '{raw_size}' out of range")); Ty::Err }
                }
            }
        }
    }

    // ---- Pass 2: check items, functions, blocks, and statements ----

    /// Pass 2: checks the body or initializer of a top-level (or nested) item.
    fn check_item(&mut self, item: &ItemKind) {
        match item {
            ItemKind::Function(v) => {
                if let Some(sig) = self.resolver.def_by_span.get(&v.node.span).and_then(|id| self.fn_sigs.get(id)).cloned() {
                    self.check_function(&v.node, sig);
                }
            }
            ItemKind::Impl(imp) => {
                let Some(&struct_id) = self.struct_by_name.get(&imp.id) else { return };
                for m in &imp.methods {
                    if !self.accepted_methods.contains(&m.node.span) { continue; }
                    if let Some(sig) = self.structs.get(&struct_id).and_then(|s| s.methods.get(&m.node.name)).cloned() {
                        self.check_function(&m.node, sig);
                    }
                }
            }
            ItemKind::Const(v) | ItemKind::Static(v) => self.check_global(&v.node),
            ItemKind::Let(l) => self.check_global(l),
            ItemKind::Struct(_) | ItemKind::Use(_, _) | ItemKind::Export(_, _) | ItemKind::Mod(_) => {}
        }
    }

    fn check_global(&mut self, l: &Let) {
        if let Some(&id) = self.resolver.def_by_span.get(&l.span) {
            let expected = self.item_types.get(&id).cloned().unwrap_or(Ty::Err);
            self.current_span = l.span;
            self.expect_expr(&l.value, &expected, l.span, &format!("initializer of '{}'", l.name));
        }
    }

    /// Type-checks a function/method body against its declared parameters and return type.
    fn check_function(&mut self, func: &Function, sig: FnSig) {
        let prev_ret = self.current_ret.replace(sig.ret.clone());
        let prev_loop = std::mem::replace(&mut self.loop_depth, 0);
        let prev_span = std::mem::replace(&mut self.current_span, func.span);

        if let SelfParam::Value(span) = func.self_param {
            let self_ty = match sig.self_struct {
                Some(id) => Ty::Struct(id),
                None => { self.error(span, "'self' is only allowed in impl methods"); Ty::Err }
            };
            self.local_types.insert(span, self_ty);
            self.local_mut.insert(span, false);
        }
        for (p, ty) in func.parameters.iter().zip(sig.params.iter()) {
            self.local_types.insert(p.span, ty.clone());
            self.local_mut.insert(p.span, false);
        }

        let body_expect = if sig.ret == Ty::Void { Expect::Stmt } else { Expect::Type(&sig.ret) };
        let body_ty = self.check_block(&func.body, body_expect);
        if sig.ret != Ty::Void && !Self::types_match(&body_ty, &sig.ret) {
            self.error(func.span, format!("function '{}' returns '{}', expected '{}'", func.name, self.format_ty(&body_ty), self.format_ty(&sig.ret)));
        }

        self.current_ret = prev_ret;
        self.loop_depth = prev_loop;
        self.current_span = prev_span;
    }

    /// Checks statements in `block` (hoisting nested `fn` signatures first) and returns its tail type.
    fn check_block(&mut self, block: &Block, expect: Expect<'_>) -> Ty {
        for stmt in &block.stmts {
            if let Stmt::Item(ItemKind::Function(v)) = stmt {
                if let Some(&id) = self.resolver.def_by_span.get(&v.node.span) {
                    let sig = self.build_fn_sig(&v.node, None);
                    self.fn_sigs.insert(id, sig);
                }
            }
        }
        let mut diverges = false;
        for stmt in &block.stmts {
            diverges |= self.check_stmt(stmt);
        }
        if let Some(tail) = &block.tail {
            self.check_expr(tail, expect)
        } else if diverges {
            Ty::Never
        } else {
            Ty::Void
        }
    }

    /// Returns `true` if the statement always diverges (e.g. `return;`).
    fn check_stmt(&mut self, stmt: &Stmt) -> bool {
        match stmt {
            Stmt::Declaration(l) => {
                let prev = std::mem::replace(&mut self.current_span, l.span);
                let declared = self.lower_type(&l.tpe);
                let val_ty = self.expect_expr(&l.value, &declared, l.span, &format!("let '{}'", l.name));
                self.local_types.insert(l.span, declared);
                self.local_mut.insert(l.span, matches!(l.mutability, Mut::Mut));
                self.current_span = prev;
                val_ty == Ty::Never
            }
            Stmt::Assign(targets, values) => {
                if targets.len() != values.len() {
                    self.error(self.current_span, format!("assignment count mismatch: {} target(s), {} value(s)", targets.len(), values.len()));
                }
                let pairs = targets.len().min(values.len());
                for i in 0..pairs {
                    let target_ty = self.check_place(&targets[i], false);
                    self.expect_expr(&values[i], &target_ty, self.current_span, "assignment");
                }
                for t in &targets[pairs..] { self.check_place(t, false); }
                for v in &values[pairs..] { self.check_expr(v, Expect::AnyValue); }
                false
            }
            Stmt::While(cond, body) => {
                self.expect_expr(cond, &Ty::Bool, self.current_span, "'while' condition");
                self.loop_depth += 1;
                self.check_expr(body, Expect::Stmt);
                self.loop_depth -= 1;
                false
            }
            Stmt::DoWhile(body, cond) => {
                self.loop_depth += 1;
                self.check_expr(body, Expect::Stmt);
                self.loop_depth -= 1;
                self.expect_expr(cond, &Ty::Bool, self.current_span, "'do ... while' condition");
                false
            }
            Stmt::Loop(body) => {
                self.loop_depth += 1;
                self.check_expr(body, Expect::Stmt);
                self.loop_depth -= 1;
                false
            }
            Stmt::For(_var, span, iter, body) => {
                let prev = std::mem::replace(&mut self.current_span, *span);
                self.expect_expr(iter, &Ty::Range, *span, "'for' iterable");
                self.local_types.insert(*span, Ty::Int);
                self.local_mut.insert(*span, false);
                self.loop_depth += 1;
                self.check_expr(body, Expect::Stmt);
                self.loop_depth -= 1;
                self.current_span = prev;
                false
            }
            Stmt::Break => { if self.loop_depth == 0 { self.error(self.current_span, "'break' outside of a loop"); } false }
            Stmt::Continue => { if self.loop_depth == 0 { self.error(self.current_span, "'continue' outside of a loop"); } false }
            Stmt::Semi(e) | Stmt::Expr(e) => self.check_expr(e, Expect::Stmt) == Ty::Never,
            Stmt::Item(item) => { self.check_item(item); false }
            Stmt::Empty => false,
        }
    }

    /// Checks an assignment target (`x`, `obj.field`, `arr[i]`), enforcing mutability and returning its type.
    fn check_place(&mut self, expr: &Expr, allow_self: bool) -> Ty {
        match expr {
            Expr::Path(path) => match self.resolver.results.get(&path.pos).copied() {
                Some(Res::Local(s)) => {
                    let ty = self.local_types.get(&s).cloned().unwrap_or(Ty::Err);
                    if !self.local_mut.get(&s).copied().unwrap_or(false) && ty != Ty::Err {
                        self.error(path.pos, format!("cannot assign to immutable variable '{}'", path.segments.join("::")));
                    }
                    ty
                }
                Some(Res::Item(id)) => match self.resolver.defs[id].def_kind {
                    DefKind::Static | DefKind::TopLevelLet => {
                        let ty = self.item_types.get(&id).cloned().unwrap_or(Ty::Err);
                        if !self.item_mut.get(&id).copied().unwrap_or(false) && ty != Ty::Err {
                            self.error(path.pos, format!("cannot assign to immutable item '{}'", path.segments.join("::")));
                        }
                        ty
                    }
                    _ => { self.error(path.pos, format!("'{}' is not an assignable variable", path.segments.join("::"))); Ty::Err }
                },
                Some(Res::Builtin(_)) => { self.error(path.pos, "cannot assign to a built-in"); Ty::Err }
                Some(Res::Err) | None => Ty::Err,
            },
            Expr::SelfValue(span) if allow_self => self.resolver.results.get(span)
                .and_then(|r| match r { Res::Local(s) => self.local_types.get(s).cloned(), _ => None })
                .unwrap_or(Ty::Err),
            Expr::Field(base, name) => {
                let base_ty = self.check_place(base, true);
                self.lookup_field(&base_ty, name)
            }
            Expr::Index(arr, idx) => {
                let arr_ty = self.check_place(arr, allow_self);
                self.index_elem_ty(arr_ty, idx)
            }
            _ => {
                self.error(self.current_span, "invalid assignment target");
                self.check_expr(expr, Expect::AnyValue);
                Ty::Err
            }
        }
    }

    // ---- Pass 2: check expressions ----

    /// Infers or checks the type of an expression under expected-type context `expect`.
    fn check_expr(&mut self, expr: &Expr, expect: Expect<'_>) -> Ty {
        match expr {
            Expr::Lit(Literal::Int(raw)) => {
                if raw.parse::<i32>().is_err() {
                    self.error(self.current_span, format!("integer literal '{raw}' out of range for 'int'"));
                    return Ty::Err;
                }
                Ty::Int
            }
            Expr::Lit(Literal::Bool(_)) => Ty::Bool,
            Expr::Lit(Literal::Str(_)) => Ty::Str,
            Expr::SelfValue(span) => match self.resolver.results.get(span).copied() {
                Some(Res::Local(s)) => self.local_types.get(&s).cloned().unwrap_or(Ty::Err),
                _ => Ty::Err,
            },
            Expr::Path(path) => match self.resolver.results.get(&path.pos).copied() {
                Some(Res::Local(s)) => self.local_types.get(&s).cloned().unwrap_or(Ty::Err),
                Some(Res::Item(id)) => match self.resolver.defs[id].def_kind {
                    DefKind::Const | DefKind::Static | DefKind::TopLevelLet => {
                        self.item_types.get(&id).cloned().unwrap_or(Ty::Err)
                    }
                    _ => { self.error(path.pos, format!("'{}' is not a value", path.segments.join("::"))); Ty::Err }
                },
                Some(Res::Builtin(_)) => { self.error(path.pos, "built-in function must be called"); Ty::Err }
                Some(Res::Err) | None => Ty::Err,
            },
            Expr::Unary(UnOp::Neg, operand) => {
                if let Expr::Lit(Literal::Int(raw)) = operand.as_ref() {
                    return if format!("-{raw}").parse::<i32>().is_ok() { Ty::Int } else {
                        self.error(self.current_span, format!("integer literal '-{raw}' out of range for 'int'"));
                        Ty::Err
                    };
                }
                if self.expect_expr(operand, &Ty::Int, self.current_span, "unary '-'") == Ty::Err { Ty::Err } else { Ty::Int }
            }
            Expr::Unary(UnOp::Not, operand) => {
                if self.expect_expr(operand, &Ty::Bool, self.current_span, "unary '!'") == Ty::Err { Ty::Err } else { Ty::Bool }
            }
            Expr::Binary(l, op, r) => match op {
                BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Rem =>
                    self.check_pair(l, r, &Ty::Int, Ty::Int, "arithmetic operator"),
                BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge =>
                    self.check_pair(l, r, &Ty::Int, Ty::Bool, "comparison"),
                BinOp::And | BinOp::Or =>
                    self.check_pair(l, r, &Ty::Bool, Ty::Bool, "logical operator"),
                BinOp::Eq | BinOp::Ne => {
                    let lt = self.check_expr(l, Expect::AnyValue);
                    let r_expect = if lt == Ty::Never { Expect::AnyValue } else { Expect::Type(&lt) };
                    let rt = self.check_expr(r, r_expect);
                    if lt == Ty::Err || rt == Ty::Err { return Ty::Err; }
                    let ok_lhs = matches!(lt, Ty::Int | Ty::Bool | Ty::Str | Ty::Never);
                    let ok_rhs = matches!(rt, Ty::Int | Ty::Bool | Ty::Str | Ty::Never);
                    if !ok_lhs || !ok_rhs || !Self::types_match(&lt, &rt) {
                        self.error(self.current_span, format!("cannot compare '{}' and '{}'", self.format_ty(&lt), self.format_ty(&rt)));
                        return Ty::Err;
                    }
                    Ty::Bool
                }
            },
            Expr::Range(s, e) => self.check_pair(s, e, &Ty::Int, Ty::Range, "range bound"),
            Expr::Return(opt) => {
                let Some(ret) = self.current_ret.clone() else {
                    self.error(self.current_span, "'return' outside of a function");
                    if let Some(e) = opt { self.check_expr(e, Expect::AnyValue); }
                    return Ty::Never;
                };
                match opt {
                    None if ret != Ty::Void && ret != Ty::Err => {
                        self.error(self.current_span, format!("missing return value: expected '{}'", self.format_ty(&ret)));
                    }
                    Some(e) => { self.expect_expr(e, &ret, self.current_span, "return value"); }
                    _ => {}
                }
                Ty::Never
            }
            Expr::Block(b) => self.check_block(b, expect),
            Expr::If(cond, then_b, else_opt) => {
                self.expect_expr(cond, &Ty::Bool, self.current_span, "'if' condition");
                match else_opt {
                    Some(else_b) => {
                        let t = self.check_expr(then_b, expect);
                        let e = self.check_expr(else_b, expect);
                        self.unify(t, e, self.current_span)
                    }
                    None if matches!(expect, Expect::Stmt) => { self.check_expr(then_b, Expect::Stmt); Ty::Void }
                    None => {
                        if self.expect_expr(then_b, &Ty::Bool, self.current_span, "'if' without 'else' as value") == Ty::Err {
                            Ty::Err
                        } else {
                            Ty::Bool
                        }
                    }
                }
            }
            Expr::Call(callee, args) => self.check_call(callee, args),
            Expr::Field(base, name) => {
                let base_ty = self.check_expr(base, Expect::AnyValue);
                self.lookup_field(&base_ty, name)
            }
            Expr::Index(arr, idx) => {
                let arr_ty = self.check_expr(arr, Expect::AnyValue);
                self.index_elem_ty(arr_ty, idx)
            }
            Expr::Array(elems) => {
                let len = elems.len() as u64;
                let mut elem_ty = match expect {
                    Expect::Type(Ty::Array(exp, _)) => (**exp).clone(),
                    _ => Ty::Never,
                };
                for e in elems {
                    match &elem_ty {
                        Ty::Err => { self.check_expr(e, Expect::AnyValue); }
                        Ty::Never => { elem_ty = self.check_expr(e, Expect::AnyValue); }
                        expected => {
                            let expected = expected.clone();
                            self.expect_expr(e, &expected, self.current_span, "array element");
                        }
                    }
                }
                if elem_ty == Ty::Err { Ty::Err } else { Ty::Array(Box::new(elem_ty), len) }
            }
            Expr::FieldInits(inits) => self.check_field_inits(inits, expect),
        }
    }

    /// Checks a method call, built-in `print(...)`, or free/nested function call.
    fn check_call(&mut self, callee: &Expr, args: &[Expr]) -> Ty {
        if let Expr::Field(base, method) = callee {
            let base_ty = self.check_expr(base, Expect::AnyValue);
            let Ty::Struct(id) = base_ty else {
                if base_ty != Ty::Err {
                    self.error(self.current_span, format!("cannot call method '{method}' on '{}'", self.format_ty(&base_ty)));
                }
                return self.check_args_any(args);
            };
            let Some(sig) = self.structs.get(&id).and_then(|s| s.methods.get(method)).cloned() else {
                self.error(self.current_span, format!("no method '{method}' on '{}'", self.format_ty(&Ty::Struct(id))));
                return self.check_args_any(args);
            };
            if sig.self_struct.is_none() {
                self.error(self.current_span, format!("'{method}' is a static function, not a method"));
            }
            self.check_call_args(method, &sig.params, args, self.current_span);
            return sig.ret;
        }

        if let Expr::Path(path) = callee {
            let name = path.segments.join("::");
            return match self.resolver.results.get(&path.pos).copied() {
                Some(Res::Builtin(Builtin::Print)) => {
                    if args.len() != 1 {
                        self.error(path.pos, format!("'print' expects 1 argument, found {}", args.len()));
                        self.check_args_any(args);
                    } else {
                        let ty = self.check_expr(&args[0], Expect::AnyValue);
                        if !matches!(ty, Ty::Int | Ty::Bool | Ty::Str | Ty::Err) {
                            self.error(path.pos, format!("cannot print value of type '{}'", self.format_ty(&ty)));
                        }
                    }
                    Ty::Void
                }
                Some(Res::Item(id)) if self.resolver.defs[id].def_kind == DefKind::Fn => {
                    let Some(sig) = self.fn_sigs.get(&id).cloned() else { return Ty::Err };
                    self.check_call_args(&name, &sig.params, args, path.pos);
                    sig.ret
                }
                Some(Res::Err) | None => self.check_args_any(args),
                Some(_) => { self.error(path.pos, format!("'{name}' is not a function")); self.check_args_any(args) }
            };
        }

        self.check_expr(callee, Expect::AnyValue);
        self.error(self.current_span, "expression is not callable");
        self.check_args_any(args)
    }

    fn check_call_args(&mut self, callee: &str, params: &[Ty], args: &[Expr], span: Span) {
        if args.len() != params.len() {
            self.error(span, format!("'{callee}' expects {} argument(s), found {}", params.len(), args.len()));
        }
        for (i, arg) in args.iter().enumerate() {
            match params.get(i) {
                Some(exp) => { self.expect_expr(arg, exp, span, &format!("argument {} to '{callee}'", i + 1)); }
                None => { self.check_expr(arg, Expect::AnyValue); }
            }
        }
    }

    fn check_args_any(&mut self, args: &[Expr]) -> Ty {
        for a in args {
            self.check_expr(a, Expect::AnyValue);
        }
        Ty::Err
    }

    /// Checks an anonymous struct literal `.{ f: v, ... }` against the expected struct type from context.
    fn check_field_inits(&mut self, inits: &[crate::ast::FieldInit], expect: Expect<'_>) -> Ty {
        let Expect::Type(Ty::Struct(id)) = expect else {
            if !matches!(expect, Expect::Type(Ty::Err)) {
                self.error(self.current_span, "cannot infer struct type for struct literal");
            }
            for init in inits { self.check_expr(&init.value, Expect::AnyValue); }
            return Ty::Err;
        };
        let Some(fields) = self.structs.get(id).map(|s| s.fields.clone()) else { return Ty::Err };
        let mut seen = HashSet::new();
        for init in inits {
            if !seen.insert(init.name.clone()) {
                self.error(init.pos, format!("duplicate field '{}' in struct literal", init.name));
            }
            if let Some(fty) = fields.get(&init.name) {
                self.expect_expr(&init.value, fty, init.pos, &format!("field '{}'", init.name));
            } else {
                self.error(init.pos, format!("unknown field '{}' on '{}'", init.name, self.format_ty(&Ty::Struct(*id))));
                self.check_expr(&init.value, Expect::AnyValue);
            }
        }
        for name in fields.keys() {
            if !seen.contains(name) {
                self.error(self.current_span, format!("missing field '{name}' in '{}'", self.format_ty(&Ty::Struct(*id))));
            }
        }
        Ty::Struct(*id)
    }

    fn lookup_field(&mut self, base_ty: &Ty, name: &str) -> Ty {
        match base_ty {
            Ty::Struct(id) => self.structs.get(id).and_then(|s| s.fields.get(name)).cloned().unwrap_or_else(|| {
                self.error(self.current_span, format!("no field '{name}' on '{}'", self.format_ty(base_ty)));
                Ty::Err
            }),
            Ty::Err => Ty::Err,
            other => {
                self.error(self.current_span, format!("cannot access field '{name}' on '{}'", self.format_ty(other)));
                Ty::Err
            }
        }
    }

    fn index_elem_ty(&mut self, arr_ty: Ty, idx: &Expr) -> Ty {
        self.expect_expr(idx, &Ty::Int, self.current_span, "array index");
        match arr_ty {
            Ty::Array(elem, _) => *elem,
            Ty::Err => Ty::Err,
            other => {
                self.error(self.current_span, format!("cannot index into '{}'", self.format_ty(&other)));
                Ty::Err
            }
        }
    }

    // ---- Core helpers ----

    /// Checks `expr` against `expected`; records a mismatch error and returns `Ty::Err` on failure.
    fn expect_expr(&mut self, expr: &Expr, expected: &Ty, span: Span, ctx: &str) -> Ty {
        let found = self.check_expr(expr, Expect::Type(expected));
        if !Self::types_match(&found, expected) {
            self.error(
                span,
                format!("{ctx}: expected '{}', found '{}'", self.format_ty(expected), self.format_ty(&found)),
            );
            return Ty::Err;
        }
        found
    }

    /// Checks two operands against `op_ty` and yields `out_ty` (or `Ty::Err` if either failed).
    fn check_pair(&mut self, l: &Expr, r: &Expr, op_ty: &Ty, out_ty: Ty, ctx: &str) -> Ty {
        let lt = self.expect_expr(l, op_ty, self.current_span, ctx);
        let rt = self.expect_expr(r, op_ty, self.current_span, ctx);
        if lt == Ty::Err || rt == Ty::Err { Ty::Err } else { out_ty }
    }

    /// Unifies two branch types (`if`/`else`), propagating `Ty::Err` and letting `Ty::Never` coerce.
    fn unify(&mut self, a: Ty, b: Ty, span: Span) -> Ty {
        match (&a, &b) {
            (Ty::Err, _) | (_, Ty::Err) => Ty::Err,
            (Ty::Never, _) => b,
            (_, Ty::Never) => a,
            _ if Self::types_match(&a, &b) => a,
            _ => {
                self.error(span, format!("incompatible branch types: '{}' and '{}'", self.format_ty(&a), self.format_ty(&b)));
                Ty::Err
            }
        }
    }

    /// Returns `true` if `a` and `b` are equal or compatible via `Ty::Err` / `Ty::Never`.
    fn types_match(a: &Ty, b: &Ty) -> bool {
        if a == b || matches!(a, Ty::Err | Ty::Never) || matches!(b, Ty::Err | Ty::Never) {
            return true;
        }
        matches!((a, b), (Ty::Array(ae, al), Ty::Array(be, bl)) if al == bl && Self::types_match(ae, be))
    }

    fn format_ty(&self, ty: &Ty) -> String {
        match ty {
            Ty::Int => "int".into(),
            Ty::Bool => "bool".into(),
            Ty::Str => "str".into(),
            Ty::Void => "void".into(),
            Ty::Never => "never".into(),
            Ty::Range => "range".into(),
            Ty::Err => "<error>".into(),
            Ty::Struct(id) => self
                .structs
                .get(id)
                .map(|s| s.name.clone())
                .unwrap_or_else(|| format!("struct#{id}")),
            Ty::Array(el, n) => format!("[{}, {}]", self.format_ty(el), n),
        }
    }

    fn error(&mut self, span: Span, msg: impl Into<String>) {
        self.errors.push(TypeError { span, message: msg.into() });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::symbol::ResolveError;

    fn analyze(src: &str) -> (Vec<ResolveError>, Vec<TypeError>) {
        let lexerdef = crate::lexer_l::lexerdef();
        let lexer = lexerdef.lexer(src);
        let (result, errs) = crate::parser_y::parse(&lexer);
        assert!(errs.is_empty(), "parse errors: {errs:?}");
        let tree = match result { Some(Ok(t)) => t, _ => panic!("AST build failed") };

        let mut resolver = Resolver::new();
        resolver.resolve(&tree);
        let mut checker = TypeChecker::new(&resolver);
        checker.check(&tree);
        let ty_errs = checker.errors;
        (resolver.errors, ty_errs)
    }

    #[test]
    fn scope_shadowing_duplicates_and_fn_boundary() {
        // Parameter shadowing + inner-block shadowing + namespace coexistence (`struct P` + `fn P`)
        let (res_errs, ty_errs) = analyze(
            "struct P { x: int }
             fn P() -> int { 1 }
             fn f(x: int) -> int {
                let x: int = x + P();
                { let x: int = 2; print(x); }
                let p: P = .{ x: x };
                p.x
             }",
        );
        assert!(res_errs.is_empty(), "{res_errs:?}");
        assert!(ty_errs.is_empty(), "{ty_errs:?}");

        // Same-scope duplicate `let`, duplicate params, and outer local capture across fn boundary
        let (res_errs, _) = analyze(
            "fn bad(a: int, a: int) {
                let x: int = 1;
                let x: int = 2;
                fn inner() { print(x); }
                inner();
             }",
        );
        assert_eq!(res_errs.len(), 3, "{res_errs:?}");
    }

    #[test]
    fn self_valid_and_invalid() {
        let (res_errs, ty_errs) = analyze(
            "struct Counter { n: int }
             impl Counter {
                fn inc(self) { self.n = self.n + 1; }
                fn get(self) -> int { self.n }
             }",
        );
        assert!(res_errs.is_empty(), "{res_errs:?}");
        assert!(ty_errs.is_empty(), "{ty_errs:?}");

        let (res_errs, _) = analyze(
            "fn free() { print(self); }
             struct S {}
             impl S {
                fn m(self) { fn nested() { print(self); } nested(); }
             }",
        );
        assert_eq!(res_errs.len(), 2, "{res_errs:?}");
    }

    #[test]
    fn init_assign_and_mutability_errors() {
        let (res_errs, ty_errs) = analyze(
            "fn helper() -> int { 1 }
             fn main() {
                let a: int = true;
                let imm: int = 1;
                imm = 2;
                let mut m: int = 1;
                m = false;
                helper() = 3;
                m, m = 1;
             }",
        );
        assert!(res_errs.is_empty(), "{res_errs:?}");
        // init mismatch, immutable assign, assign type mismatch, invalid target, count mismatch
        assert!(ty_errs.len() >= 5, "{ty_errs:?}");
    }

    #[test]
    fn operators_conditions_loops_and_do_while() {
        let (res_errs, ty_errs) = analyze(
            "fn main() {
                let mut i: int = 0;
                do {
                    i = i + 1;
                    if i == 2 { continue; }
                } while i < 5;
                let min_i: int = -2147483648;
                print(min_i);
             }",
        );
        assert!(res_errs.is_empty(), "{res_errs:?}");
        assert!(ty_errs.is_empty(), "{ty_errs:?}");

        let (res_errs, ty_errs) = analyze(
            "fn main() {
                let _a: int = 1 + true;
                let _b: bool = !1;
                let _c: bool = true < false;
                if 1 {}
                while 0 {}
                do {} while 123;
                for i in 1 {}
                let _d: int = if true { 1 };
                break;
                continue;
             }",
        );
        assert!(res_errs.is_empty(), "{res_errs:?}");
        assert!(ty_errs.len() >= 10, "{ty_errs:?}");
    }

    #[test]
    fn calls_print_arrays_overflow_and_poisoning() {
        let (res_errs, ty_errs) = analyze(
            "fn void_fn() {}
             fn take_int(x: int) -> int { x }
             fn main() {
                let _big: int = 2147483648;
                let _zero: [int, 0] = [1];
                take_int(true);
                take_int(1, 2);
                print();
                print(void_fn());
                // Undeclared `missing` must NOT cause extra cascading type errors:
                let _use_missing: int = missing + 1;
             }",
        );
        assert_eq!(res_errs.len(), 1, "{res_errs:?}");
        // overflow, zero-size array, wrong arg type, wrong arg count, print arity, print void
        assert_eq!(ty_errs.len(), 6, "{ty_errs:?}");
    }

    #[test]
    fn check_main_validation() {
        let check_entry = |src: &str| {
            let lexerdef = crate::lexer_l::lexerdef();
            let lexer = lexerdef.lexer(src);
            let (result, errs) = crate::parser_y::parse(&lexer);
            assert!(errs.is_empty(), "parse errors: {errs:?}");
            let tree = match result { Some(Ok(t)) => t, _ => panic!("AST build failed") };
            let mut resolver = Resolver::new();
            resolver.resolve(&tree);
            let mut checker = TypeChecker::new(&resolver);
            checker.check(&tree);
            checker.check_main(&tree);
            checker.errors
        };

        assert!(check_entry("fn main() {}").is_empty());
        assert_eq!(check_entry("fn helper() {}").len(), 1);
        assert_eq!(check_entry("fn main(x: int) {}").len(), 1);
        assert_eq!(check_entry("fn main() -> int { 0 }").len(), 1);
        assert_eq!(check_entry("fn main(x: int) -> int { x }").len(), 2);
    }
}
