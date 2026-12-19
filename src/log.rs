use std::collections::HashMap;
use std::fmt::Write;

use lrlex::DefaultLexerTypes;
use lrpar::NonStreamingLexer;

use crate::error::CompileError;
use crate::symbol::{Resolver, SymbolId, SymbolKind};
use crate::tac::{Operand, Quad, TacOp, TacProgram};
use crate::typeck::{Ty, TypeChecker};

/// Single symbol entry serialized into the `"symbols"` array of `<input>.log`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogSymbol {
    pub id: String,
    pub name: String,
    pub ty: String,
    pub scope: String,
    pub line: Option<usize>,
}

/// Scalar value inside a JSON TAC quadruple `[op, arg1, arg2, result]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JsonAtom {
    Null,
    Bool(bool),
    Int(i32),
    Str(String),
}

/// Four-element TAC quadruple serialized as `[op, arg1, arg2, result]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogQuad {
    pub op: &'static str,
    pub arg1: JsonAtom,
    pub arg2: JsonAtom,
    pub result: JsonAtom,
}

/// Structured compilation log written as UTF-8 JSON to `<input>.log`.
#[derive(Debug)]
pub struct CompileLog {
    pub source: String,
    pub status: &'static str,
    pub errors: Vec<CompileError>,
    pub symbols: Option<Vec<LogSymbol>>,
    pub tac: Option<Vec<LogQuad>>,
}

impl CompileLog {
    /// Constructs a `"failed"` compilation log with errors and any partial symbols/TAC collected.
    pub fn failed(
        source: String,
        errors: Vec<CompileError>,
        symbols: Option<Vec<LogSymbol>>,
        tac: Option<Vec<LogQuad>>,
    ) -> Self {
        Self { source, status: "failed", errors, symbols, tac }
    }

    /// Constructs a `"success"` compilation log with the final symbol table and TAC quadruples.
    pub fn success(source: String, symbols: Vec<LogSymbol>, tac: Vec<LogQuad>) -> Self {
        Self {
            source,
            status: "success",
            errors: Vec::new(),
            symbols: Some(symbols),
            tac: Some(tac),
        }
    }

    /// Serializes this compilation log as formatted UTF-8 JSON.
    pub fn to_json(&self) -> String {
        let mut out = String::new();
        out.push_str("{\n");

        out.push_str("  \"source\": ");
        write_json_str(&mut out, &self.source);
        out.push_str(",\n");

        out.push_str("  \"status\": ");
        write_json_str(&mut out, self.status);
        out.push_str(",\n");

        out.push_str("  \"errors\": ");
        write_errors(&mut out, &self.errors);
        out.push_str(",\n");

        out.push_str("  \"symbols\": ");
        match &self.symbols {
            None => out.push_str("null"),
            Some(syms) => write_symbols(&mut out, syms),
        }
        out.push_str(",\n");

        out.push_str("  \"tac\": ");
        match &self.tac {
            None => out.push_str("null"),
            Some(quads) => write_quads(&mut out, quads),
        }
        out.push_str("\n}\n");
        out
    }
}

/// Builds the JSON symbol table from `Resolver::symbols` and `TypeChecker` tables.
/// Preserves all declared symbols even when semantic analysis recorded errors.
pub fn build_symbols(
    resolver: &Resolver,
    checker: &TypeChecker<'_>,
    lexer: &dyn NonStreamingLexer<DefaultLexerTypes<u32>>,
) -> Vec<LogSymbol> {
    resolver
        .symbols
        .iter()
        .map(|sym| {
            let ty = match sym.kind {
                SymbolKind::Fn => match checker.fn_sigs.get(&sym.id) {
                    Some(sig) => {
                        let params: Vec<String> = sig.params.iter().map(Ty::display_name).collect();
                        format!("fn({}) -> {}", params.join(", "), sig.ret.display_name())
                    }
                    None => "fn".to_string(),
                },
                _ => checker
                    .sym_types
                    .get(&sym.id)
                    .map(Ty::display_name)
                    .unwrap_or_else(|| "unknown".to_string()),
            };
            let ((line, _), _) = lexer.line_col(sym.span);
            LogSymbol {
                id: format_symbol_id(sym.id),
                name: sym.name.clone(),
                ty,
                scope: sym.scope.clone(),
                line: Some(line),
            }
        })
        .collect()
}

/// Flattens a `TacProgram` into four-element JSON quadruples, mapping variable
/// names back to their canonical `"v<n>"` symbol IDs.
pub fn build_tac(program: &TacProgram) -> Vec<LogQuad> {
    let mut out = Vec::new();
    let multi_section = !program.init_quads.is_empty() || program.functions.len() > 1;

    if !program.init_quads.is_empty() {
        out.push(func_marker("init"));
        for q in &program.init_quads {
            out.push(convert_quad(q, &HashMap::new(), &program.global_symbols));
        }
    }

    for func in &program.functions {
        if multi_section {
            out.push(func_marker(&func.name));
        }
        for q in &func.quads {
            out.push(convert_quad(q, &func.var_symbols, &program.global_symbols));
        }
    }

    out
}

/// Formats a 0-based `SymbolId` as the 1-based `"v<n>"` identifier used in JSON logs.
fn format_symbol_id(id: SymbolId) -> String {
    format!("v{}", id + 1)
}

/// Creates a `["FUNC", name, null, null]` separator quad for multi-function JSON TAC logs.
fn func_marker(name: &str) -> LogQuad {
    LogQuad {
        op: "FUNC",
        arg1: JsonAtom::Str(name.to_string()),
        arg2: JsonAtom::Null,
        result: JsonAtom::Null,
    }
}

/// Converts a TAC [`Quad`] into a serializable [`LogQuad`].
fn convert_quad(
    q: &Quad,
    local_syms: &HashMap<String, SymbolId>,
    global_syms: &HashMap<String, SymbolId>,
) -> LogQuad {
    LogQuad {
        op: tac_op_name(q.op),
        arg1: convert_operand(q.arg1.as_ref(), local_syms, global_syms),
        arg2: convert_operand(q.arg2.as_ref(), local_syms, global_syms),
        result: convert_operand(q.result.as_ref(), local_syms, global_syms),
    }
}

/// Maps a [`TacOp`] to its uppercase opcode string in the JSON log format.
fn tac_op_name(op: TacOp) -> &'static str {
    match op {
        TacOp::Assign => "ASSIGN",
        TacOp::Neg => "NEG",
        TacOp::Not => "NOT",
        TacOp::Add => "ADD",
        TacOp::Sub => "SUB",
        TacOp::Mul => "MUL",
        TacOp::Div => "DIV",
        TacOp::Rem => "REM",
        TacOp::Eq => "EQ",
        TacOp::Ne => "NE",
        TacOp::Lt => "LT",
        TacOp::Le => "LE",
        TacOp::Gt => "GT",
        TacOp::Ge => "GE",
        TacOp::Label => "LABEL",
        TacOp::Goto => "GOTO",
        TacOp::IfTrue => "IF_TRUE",
        TacOp::IfFalse => "IF_FALSE",
        TacOp::Print => "PRINT",
        TacOp::Param => "PARAM",
        TacOp::Call => "CALL",
        TacOp::Return => "RETURN",
    }
}

/// Converts an optional TAC [`Operand`] into a [`JsonAtom`], mapping variables to `"v<n>"` IDs.
fn convert_operand(
    op: Option<&Operand>,
    local_syms: &HashMap<String, SymbolId>,
    global_syms: &HashMap<String, SymbolId>,
) -> JsonAtom {
    match op {
        None => JsonAtom::Null,
        Some(Operand::Int(n)) => JsonAtom::Int(*n),
        Some(Operand::Bool(b)) => JsonAtom::Bool(*b),
        Some(Operand::Str(s)) => JsonAtom::Str(s.clone()),
        Some(Operand::Var(name)) => {
            let mapped = local_syms
                .get(name)
                .or_else(|| global_syms.get(name))
                .map(|&id| format_symbol_id(id))
                .unwrap_or_else(|| name.clone());
            JsonAtom::Str(mapped)
        }
        Some(Operand::Temp(id)) => JsonAtom::Str(format!("t{}", id + 1)),
        Some(Operand::Label(id)) => JsonAtom::Str(format!("L{id}")),
        Some(Operand::Func(name)) => JsonAtom::Str(name.clone()),
    }
}

// ---- RFC 8259 JSON writers ----

/// Appends the JSON array of compilation errors to `out`.
fn write_errors(out: &mut String, errors: &[CompileError]) {
    if errors.is_empty() {
        out.push_str("[]");
        return;
    }
    out.push_str("[\n");
    for (i, err) in errors.iter().enumerate() {
        out.push_str("    {\n");
        out.push_str("      \"code\": ");
        write_json_str(out, err.code().as_str());
        out.push_str(",\n      \"line\": ");
        write_opt_usize(out, err.line());
        out.push_str(",\n      \"message\": ");
        write_json_str(out, &err.message());
        out.push_str("\n    }");
        if i + 1 < errors.len() {
            out.push(',');
        }
        out.push('\n');
    }
    out.push_str("  ]");
}

/// Appends the JSON array of symbol table entries to `out`.
fn write_symbols(out: &mut String, symbols: &[LogSymbol]) {
    if symbols.is_empty() {
        out.push_str("[]");
        return;
    }
    out.push_str("[\n");
    for (i, sym) in symbols.iter().enumerate() {
        out.push_str("    {\"id\": ");
        write_json_str(out, &sym.id);
        out.push_str(", \"name\": ");
        write_json_str(out, &sym.name);
        out.push_str(", \"type\": ");
        write_json_str(out, &sym.ty);
        out.push_str(", \"scope\": ");
        write_json_str(out, &sym.scope);
        out.push_str(", \"line\": ");
        write_opt_usize(out, sym.line);
        out.push('}');
        if i + 1 < symbols.len() {
            out.push(',');
        }
        out.push('\n');
    }
    out.push_str("  ]");
}

/// Appends the JSON array of TAC quadruples to `out`.
fn write_quads(out: &mut String, quads: &[LogQuad]) {
    if quads.is_empty() {
        out.push_str("[]");
        return;
    }
    out.push_str("[\n");
    for (i, q) in quads.iter().enumerate() {
        out.push_str("    [");
        write_json_str(out, q.op);
        out.push_str(", ");
        write_atom(out, &q.arg1);
        out.push_str(", ");
        write_atom(out, &q.arg2);
        out.push_str(", ");
        write_atom(out, &q.result);
        out.push(']');
        if i + 1 < quads.len() {
            out.push(',');
        }
        out.push('\n');
    }
    out.push_str("  ]");
}

/// Appends a single [`JsonAtom`] scalar value to `out`.
fn write_atom(out: &mut String, atom: &JsonAtom) {
    match atom {
        JsonAtom::Null => out.push_str("null"),
        JsonAtom::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        JsonAtom::Int(n) => {
            let _ = write!(out, "{n}");
        }
        JsonAtom::Str(s) => write_json_str(out, s),
    }
}

/// Appends an optional integer as a JSON number or `null`.
fn write_opt_usize(out: &mut String, val: Option<usize>) {
    match val {
        Some(n) => {
            let _ = write!(out, "{n}");
        }
        None => out.push_str("null"),
    }
}

/// Appends an RFC 8259 escaped JSON string literal to `out`.
fn write_json_str(out: &mut String, s: &str) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\x08' => out.push_str("\\b"),
            '\x0c' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}
