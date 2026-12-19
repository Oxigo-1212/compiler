use std::fmt;

use crate::typeck::Ty;

use super::{Operand, Quad, TacFunction, TacOp, TacProgram};

/// Formats an internal [`Ty`] for textual TAC output.
fn format_ty(ty: &Ty) -> String {
    match ty {
        Ty::Int => "int".into(),
        Ty::Bool => "bool".into(),
        Ty::Str => "str".into(),
        Ty::Void => "void".into(),
        Ty::Never => "never".into(),
        Ty::Range => "range".into(),
        Ty::Array(el, n) => format!("[{}, {n}]", format_ty(el)),
        Ty::Err => "<error>".into(),
    }
}

/// Writes a sequence of quadruples, indenting non-label instructions by four spaces.
fn write_quads(f: &mut fmt::Formatter<'_>, quads: &[Quad]) -> fmt::Result {
    for q in quads {
        if q.op == TacOp::Label {
            writeln!(f, "{q}")?;
        } else {
            writeln!(f, "    {q}")?;
        }
    }
    Ok(())
}

impl fmt::Display for Operand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Operand::Int(n) => write!(f, "{n}"),
            Operand::Bool(b) => write!(f, "{b}"),
            Operand::Str(s) => write!(f, "{s:?}"),
            Operand::Var(name) | Operand::Func(name) => write!(f, "{name}"),
            Operand::Temp(id) => write!(f, "t{id}"),
            Operand::Label(id) => write!(f, "L{id}"),
        }
    }
}

impl fmt::Display for Quad {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (a1, a2, res) = (self.arg1.as_ref(), self.arg2.as_ref(), self.result.as_ref());
        if let Some(sym) = self.op.bin_sym() {
            return write!(f, "{} = {} {sym} {}", res.unwrap(), a1.unwrap(), a2.unwrap());
        }
        match self.op {
            TacOp::Assign => write!(f, "{} = {}", res.unwrap(), a1.unwrap()),
            TacOp::Neg => write!(f, "{} = -{}", res.unwrap(), a1.unwrap()),
            TacOp::Not => write!(f, "{} = !{}", res.unwrap(), a1.unwrap()),
            TacOp::Label => write!(f, "{}:", a1.unwrap()),
            TacOp::Goto => write!(f, "goto {}", a1.unwrap()),
            TacOp::IfTrue => write!(f, "if {} goto {}", a1.unwrap(), a2.unwrap()),
            TacOp::IfFalse => write!(f, "ifFalse {} goto {}", a1.unwrap(), a2.unwrap()),
            TacOp::Print => write!(f, "print {}", a1.unwrap()),
            TacOp::Param => write!(f, "param {}", a1.unwrap()),
            TacOp::Call => match res {
                Some(r) => write!(f, "{r} = call {}, {}", a1.unwrap(), a2.unwrap()),
                None => write!(f, "call {}, {}", a1.unwrap(), a2.unwrap()),
            },
            TacOp::Return => match a1 {
                Some(v) => write!(f, "return {v}"),
                None => write!(f, "return"),
            },
            _ => unreachable!(),
        }
    }
}

impl fmt::Display for TacFunction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let params: Vec<_> = self.params.iter().map(|(n, t)| format!("{n}: {}", format_ty(t))).collect();
        writeln!(f, "fn {}({}) -> {}:", self.name, params.join(", "), format_ty(&self.ret_ty))?;
        write_quads(f, &self.quads)
    }
}

impl fmt::Display for TacProgram {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if !self.globals.is_empty() {
            for (name, ty) in &self.globals {
                writeln!(f, "global {name}: {}", format_ty(ty))?;
            }
            if !self.init_quads.is_empty() {
                writeln!(f, "init:")?;
                write_quads(f, &self.init_quads)?;
            }
            writeln!(f)?;
        }
        for (i, func) in self.functions.iter().enumerate() {
            if i > 0 {
                writeln!(f)?;
            }
            write!(f, "{func}")?;
        }
        Ok(())
    }
}
