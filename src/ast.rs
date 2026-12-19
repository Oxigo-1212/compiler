use lrpar::Span;

#[derive(Debug)]
pub struct Type {
    pub kind: TypeKind,
    pub span: Span,
}

#[derive(Debug)]
pub enum TypeKind {
    Int32,
    Bool,
    Str,
    Array(Box<Type>, String), // Size is raw digits, checked in type checking.
}

#[derive(Debug)]
pub enum Literal {
    Int(String), // raw digit text; range-checked in type checking
    Bool(bool),
    Str(String),
}

#[derive(Debug)]
pub struct Expr {
    pub kind: ExprKind,
    pub span: Span,
}

#[derive(Debug)]
pub enum ExprKind {
    Lit(Literal),
    Ident(String),
    Array(Vec<Expr>),
    Call(Box<Expr>, Vec<Expr>),          // callee, arguments: f(1, 2)
    Index(Box<Expr>, Box<Expr>),         // array, index: a[0]
    Unary(UnOp, Box<Expr>),              // operator, operand: -x, !b
    Binary(Box<Expr>, BinOp, Box<Expr>), // left, operator, right: a + b
    Range(Box<Expr>, Box<Expr>),
    Return(Option<Box<Expr>>),
    If(Box<Expr>, Box<Expr>, Option<Box<Expr>>), // condition, then-branch, else-branch (None: no else)
    Block(Block),                                // { stmts; tail }
}

#[derive(Debug)]
pub enum BinOp {
    Or,  // ||
    And, // &&
    Eq,  // ==
    Ne,  // !=
    Lt,  // <
    Le,  // <=
    Gt,  // >
    Ge,  // >=
    Add, // +
    Sub, // -
    Mul, // *
    Div, // /
    Rem, // %
}

#[derive(Debug)]
pub enum UnOp {
    Neg, // -x
    Not, // !b
}

#[derive(Debug)]
pub struct Stmt {
    pub kind: StmtKind,
    pub span: Span,
}

#[derive(Debug)]
pub enum StmtKind {
    Declaration(Let),                        // let mut x: int = 1;
    While(Box<Expr>, Box<Expr>),             // condition, body: while c { }
    DoWhile(Box<Expr>, Box<Expr>),           // body, condition: do { } while c;
    Loop(Box<Expr>),                         // body: loop { }
    For(String, Span, Box<Expr>, Box<Expr>), // variable, its span, iterable, body: for i in 0..n { }
    Break,                                   // break;
    Continue,                                // continue;
    Semi(Expr),                              // expression with `;`: f(); value discarded
    Expr(Expr),                              // nested block or `if` without `;`: becomes the tail if last
    Empty,                                   // lone `;`
    Item(ItemKind),                          // nested item: fn h() {} inside a block
    Assign(Vec<Expr>, Vec<Expr>),            // targets, values matched by index: a, b = b, a;
}

#[derive(Debug)]
pub struct Block {
    pub stmts: Vec<Stmt>,
    pub tail: Option<Box<Expr>>, // None: block has no value
    pub span: Span,
}

#[derive(Debug)]
pub struct Let {
    pub name: String,
    pub tpe: Type,
    pub value: Expr,
    pub mutability: Mut,
    pub span: Span,
}

#[derive(Debug)]
pub enum Mut {
    Not,
    Mut,
}

#[derive(Debug)]
pub enum ItemKind {
    Function(Function),
    Let(Let),    // top-level let
    Const(Let),  // const X: int = 1;  never changes (mutability always Not)
    Static(Let), // static [mut] X: int = 1;  one location for the whole program
}

#[derive(Debug)]
pub struct Parameter {
    pub name: String,
    pub return_type: Type,
    pub span: Span,
}

#[derive(Debug)]
pub struct Function {
    pub name: String,
    pub parameters: Vec<Parameter>,
    pub return_type: Option<Type>, // None: no `-> Type`, returns no value
    pub body: Block,
    pub span: Span,
}

impl Type {
    /// Creates a type annotation AST node with its source `span`.
    pub fn new(kind: TypeKind, span: Span) -> Self {
        Type { kind, span }
    }
}

impl Expr {
    /// Creates an expression AST node with its source `span`.
    pub fn new(kind: ExprKind, span: Span) -> Self {
        Expr { kind, span }
    }
}

impl Stmt {
    /// Creates a statement AST node with its source `span`.
    pub fn new(kind: StmtKind, span: Span) -> Self {
        Stmt { kind, span }
    }
}

impl Block {
    /// Creates a block AST node from its statements, optional tail expression, and source `span`.
    pub fn new(stmts: Vec<Stmt>, tail: Option<Box<Expr>>, span: Span) -> Self {
        Block { stmts, tail, span }
    }
}

impl Let {
    /// Creates a variable/constant/static binding AST node.
    pub fn new(name: String, tpe: Type, value: Expr, mutability: Mut, span: Span) -> Self {
        Let { name, tpe, value, mutability, span }
    }
}

impl Parameter {
    /// Creates a function parameter AST node with its name, type, and source `span`.
    pub fn new(name: String, return_type: Type, span: Span) -> Self {
        Parameter { name, return_type, span }
    }
}

impl Function {
    /// Creates a function declaration AST node.
    pub fn new(
        name: String,
        parameters: Vec<Parameter>,
        return_type: Option<Type>,
        body: Block,
        span: Span,
    ) -> Self {
        Function { name, parameters, return_type, body, span }
    }
}
