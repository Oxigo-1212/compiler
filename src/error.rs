use lrlex::DefaultLexerTypes;
use lrpar::{LexError, LexParseError, Lexeme, NonStreamingLexer, Span};

use crate::symbol::ResolveError;
use crate::typeck::TypeError;
// @doc: error-report
/// An error found while compiling, stored as plain values so later passes
/// can create one without going through lrpar.
pub enum CompileError {
    Lex { line: usize, col: usize, text: String },
    Parse { line: usize, col: usize, found: String },
    AST { line: usize, col: usize, message: String },
    Resolve { line: usize, col: usize, message: String },
    Type { line: usize, col: usize, message: String },
}

pub enum ActionError {
    ConversionError,
    BadStringError{ line: usize, col: usize, message: String }
}

impl ActionError {
    pub fn into_compile_error(self) -> Option<CompileError> {
        match self {
            ActionError::ConversionError => None,
            ActionError::BadStringError { line, col, message } => {
                Some(CompileError::AST { line, col, message })
            }
        }

    }
}

impl CompileError {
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
                CompileError::Lex { line, col, text }
            }
            LexParseError::ParseError(pe) => {
                let span: Span = pe.lexeme().span();
                let ((line, col), _) = lexer.line_col(span);
                let found = match lexer.span_str(span) {
                    "" => "end of file".to_string(),
                    s => format!("'{s}'"),
                };
                CompileError::Parse { line, col, found }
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
        CompileError::Resolve { line, col, message }
    }

    /// Converts a type-checking error by translating its `Span` to `(line, col)`.
    pub fn from_type(
        e: &TypeError,
        lexer: &dyn NonStreamingLexer<DefaultLexerTypes<u32>>,
    ) -> CompileError {
        let ((line, col), _) = lexer.line_col(e.span);
        CompileError::Type {
            line,
            col,
            message: e.message.clone(),
        }
    }

    /// Prints the error in rustc style: message, location, source line, marker.
    pub fn report(&self, path: &str, input: &str) {
        let (line, col, message) = match self {
            CompileError::Lex { line, col, text } => {
                (*line, *col, format!("unknown character '{text}'"))
            }
            CompileError::Parse { line, col, found } => {
                (*line, *col, format!("unexpected {found}"))
            }
            CompileError::AST { line, col, message }
            | CompileError::Resolve { line, col, message }
            | CompileError::Type { line, col, message } => (*line, *col, message.clone()),
        };
        let source = input.lines().nth(line - 1).unwrap_or("");
        let gutter = " ".repeat(line.to_string().len());
        eprintln!("error: {message}");
        eprintln!("{gutter}--> {path}:{line}:{col}");
        eprintln!("{gutter} |");
        eprintln!("{line} | {source}");
        // ponytail: counts characters, so tabs in the source line misplace the `^`.
        eprintln!("{gutter} | {}^", " ".repeat(col - 1));
    }
}
