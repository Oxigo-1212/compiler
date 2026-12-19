use lrlex::DefaultLexerTypes;
use lrpar::{LexError, LexParseError, Lexeme, NonStreamingLexer, Span};

use crate::symbol::ResolveError;
use crate::typeck::TypeError;
/// Assignment 02 error classification codes emitted in the JSON compilation log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub enum ErrorCode {
    Lex,
    Syn,
    Ast,
    Sem,
    Tac,
    Jvm,
    Opt,
    Other,
}

impl ErrorCode {
    /// Returns the 3-letter uppercase code string written to JSON logs.
    #[allow(dead_code)]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Lex => "LEX",
            Self::Syn => "SYN",
            Self::Ast => "AST",
            Self::Sem => "SEM",
            Self::Tac => "TAC",
            Self::Jvm => "JVM",
            Self::Opt => "OPT",
            Self::Other => "OTH",
        }
    }
}

// @doc: error-report
/// An error found while compiling, stored as plain values so later passes
/// can create one without going through lrpar.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(dead_code)]
pub enum CompileError {
    Lex { line: Option<usize>, col: Option<usize>, text: String },
    Parse { line: Option<usize>, col: Option<usize>, found: String },
    AST { line: Option<usize>, col: Option<usize>, message: String },
    Resolve { line: Option<usize>, col: Option<usize>, message: String },
    Type { line: Option<usize>, col: Option<usize>, message: String },
    Tac { line: Option<usize>, col: Option<usize>, message: String },
    Jvm { line: Option<usize>, col: Option<usize>, message: String },
    Opt { line: Option<usize>, col: Option<usize>, message: String },
    Other { line: Option<usize>, col: Option<usize>, message: String },
}

pub enum ActionError {
    ConversionError,
    BadStringError { line: usize, col: usize, message: String },
}

impl ActionError {
    /// Converts a parser semantic-action error into a reportable [`CompileError`], if applicable.
    pub fn into_compile_error(self) -> Option<CompileError> {
        match self {
            ActionError::ConversionError => None,
            ActionError::BadStringError { line, col, message } => Some(CompileError::AST {
                line: Some(line),
                col: Some(col),
                message,
            }),
        }
    }
}

impl CompileError {
    /// Returns the Assignment 02 classification code for this error.
    #[allow(dead_code)]
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::Lex { .. } => ErrorCode::Lex,
            Self::Parse { .. } => ErrorCode::Syn,
            Self::AST { .. } => ErrorCode::Ast,
            Self::Resolve { .. } | Self::Type { .. } => ErrorCode::Sem,
            Self::Tac { .. } => ErrorCode::Tac,
            Self::Jvm { .. } => ErrorCode::Jvm,
            Self::Opt { .. } => ErrorCode::Opt,
            Self::Other { .. } => ErrorCode::Other,
        }
    }

    /// Returns the 1-based source line number, or `None` when unavailable.
    pub fn line(&self) -> Option<usize> {
        match self {
            Self::Lex { line, .. }
            | Self::Parse { line, .. }
            | Self::AST { line, .. }
            | Self::Resolve { line, .. }
            | Self::Type { line, .. }
            | Self::Tac { line, .. }
            | Self::Jvm { line, .. }
            | Self::Opt { line, .. }
            | Self::Other { line, .. } => *line,
        }
    }

    /// Returns the 1-based source column number, or `None` when unavailable.
    pub fn col(&self) -> Option<usize> {
        match self {
            Self::Lex { col, .. }
            | Self::Parse { col, .. }
            | Self::AST { col, .. }
            | Self::Resolve { col, .. }
            | Self::Type { col, .. }
            | Self::Tac { col, .. }
            | Self::Jvm { col, .. }
            | Self::Opt { col, .. }
            | Self::Other { col, .. } => *col,
        }
    }

    /// Formats the human-readable diagnostic message shared by stderr reports and JSON logs.
    pub fn message(&self) -> String {
        match self {
            Self::Lex { text, .. } => format!("unknown character '{text}'"),
            Self::Parse { found, .. } => format!("unexpected {found}"),
            Self::AST { message, .. }
            | Self::Resolve { message, .. }
            | Self::Type { message, .. }
            | Self::Tac { message, .. }
            | Self::Jvm { message, .. }
            | Self::Opt { message, .. }
            | Self::Other { message, .. } => message.clone(),
        }
    }

    /// Creates a TAC-generation phase error.
    #[allow(dead_code)]
    pub fn tac(line: Option<usize>, message: impl Into<String>) -> Self {
        Self::Tac { line, col: None, message: message.into() }
    }

    /// Creates a JVM/Jasmin backend error.
    #[allow(dead_code)]
    pub fn jvm(line: Option<usize>, message: impl Into<String>) -> Self {
        Self::Jvm { line, col: None, message: message.into() }
    }

    /// Creates a TAC optimizer phase error.
    #[allow(dead_code)]
    pub fn opt(line: Option<usize>, message: impl Into<String>) -> Self {
        Self::Opt { line, col: None, message: message.into() }
    }

    /// Creates an uncategorized (e.g. I/O) compiler error.
    #[allow(dead_code)]
    pub fn other(message: impl Into<String>) -> Self {
        Self::Other { line: None, col: None, message: message.into() }
    }

    /// The only place that reads lrpar's error API.
    pub fn from_lrpar(
        e: &LexParseError<u32, DefaultLexerTypes<u32>>,
        lexer: &dyn NonStreamingLexer<DefaultLexerTypes<u32>>,
        input: &str,
    ) -> CompileError {
        match e {
            LexParseError::LexError(le) => {
                let start = le.span().start();
                let ((line, col), _) = lexer.line_col(le.span());
                // lrlex reports an empty span, so take the character at the start.
                let text = input[start..].chars().next().map(String::from).unwrap_or_default();
                CompileError::Lex { line: Some(line), col: Some(col), text }
            }
            LexParseError::ParseError(pe) => {
                let span: Span = pe.lexeme().span();
                let ((line, col), _) = lexer.line_col(span);
                let found = match lexer.span_str(span) {
                    "" => "end of file".to_string(),
                    s => format!("'{s}'"),
                };
                CompileError::Parse { line: Some(line), col: Some(col), found }
            }
        }
    }

    /// Converts a name-resolution error by translating its `Span` to `(line, col)`.
    pub fn from_resolve(
        e: &ResolveError,
        lexer: &dyn NonStreamingLexer<DefaultLexerTypes<u32>>,
    ) -> CompileError {
        let (span, message) = match e {
            ResolveError::UnresolvedName { name, span } => {
                (*span, format!("unresolved name '{name}'"))
            }
            ResolveError::DuplicateDefinition { name, span } => {
                (*span, format!("duplicate definition '{name}'"))
            }
            ResolveError::DuplicateParameter { name, span } => {
                (*span, format!("duplicate parameter '{name}'"))
            }
        };
        let ((line, col), _) = lexer.line_col(span);
        CompileError::Resolve { line: Some(line), col: Some(col), message }
    }

    /// Converts a type-checking error by translating its `Span` to `(line, col)`.
    /// File-level errors with an empty `0..0` span map to `line: None` so JSON logs emit `null`.
    pub fn from_type(
        e: &TypeError,
        lexer: &dyn NonStreamingLexer<DefaultLexerTypes<u32>>,
    ) -> CompileError {
        let (line, col) = if e.span == Span::new(0, 0) {
            (None, None)
        } else {
            let ((l, c), _) = lexer.line_col(e.span);
            (Some(l), Some(c))
        };
        CompileError::Type {
            line,
            col,
            message: e.message.clone(),
        }
    }

    /// Prints the error in rustc style: message, location, source line, marker.
    /// Falls back to a location-free message when `line` or `col` is unavailable.
    pub fn report(&self, path: &str, input: &str) {
        let message = self.message();
        eprintln!("error: {message}");

        match (self.line(), self.col()) {
            (Some(line), Some(col)) if line >= 1 && col >= 1 => {
                let source = input.lines().nth(line - 1).unwrap_or("");
                let gutter = " ".repeat(line.to_string().len());
                eprintln!("{gutter}--> {path}:{line}:{col}");
                eprintln!("{gutter} |");
                eprintln!("{line} | {source}");
                // ponytail: counts characters, so tabs in the source line misplace the `^`.
                eprintln!("{gutter} | {}^", " ".repeat(col - 1));
            }
            (Some(line), _) if line >= 1 => {
                eprintln!(" --> {path}:{line}");
            }
            _ if !path.is_empty() => {
                eprintln!(" --> {path}");
            }
            _ => {}
        }
    }
}
