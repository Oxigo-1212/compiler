use std::collections::HashMap;
use std::fmt::Write;

use crate::tac::{TacFunction, TacOp};
use crate::typeck::Ty;

use super::format::{escape_jasmin_str, int_const_insn, ty_desc};
use super::ir::{decode_function, Instr, Place, Terminator, Value};
use super::JasminEmitter;

struct MethodBuf {
    var_slots: HashMap<String, u16>,
    temp_slots: Vec<u16>,
    max_locals: u16,
    cur_stack: i32,
    max_stack: i32,
    body: String,
}

impl MethodBuf {
    /// Maps parameters, local variables, and TAC temporaries to JVM local variable slots.
    /// `main([Ljava/lang/String;)V` reserves slot `0` for `args`.
    fn new(func: &TacFunction) -> Self {
        let mut var_slots = HashMap::new();
        let mut next: u16 = u16::from(func.name == "main");

        for (name, _) in &func.params {
            var_slots.insert(name.clone(), next);
            next += 1;
        }
        let mut locals: Vec<&String> = func.var_types.keys().collect();
        locals.sort();
        for name in locals {
            if !var_slots.contains_key(name) {
                var_slots.insert(name.clone(), next);
                next += 1;
            }
        }
        let mut temp_slots = Vec::with_capacity(func.temp_types.len());
        for _ in 0..func.temp_types.len() {
            temp_slots.push(next);
            next += 1;
        }

        Self {
            var_slots,
            temp_slots,
            max_locals: next,
            cur_stack: 0,
            max_stack: 0,
            body: String::new(),
        }
    }

    /// Appends one indented Jasmin instruction and updates the tracked operand stack depth.
    fn emit(&mut self, line: &str, delta: i32) {
        let _ = writeln!(self.body, "    {line}");
        self.cur_stack = (self.cur_stack + delta).max(0);
        self.max_stack = self.max_stack.max(self.cur_stack);
    }

    /// Appends a branch target label (`<label>:`) to the method body.
    fn emit_label(&mut self, label: &str) {
        let _ = writeln!(self.body, "{label}:");
    }
}

impl<'a> JasminEmitter<'a> {
    /// Decodes a `TacFunction` into basic blocks and emits its complete `.method ... .end method` block.
    pub(super) fn emit_method(&mut self, func: &TacFunction, access: &str, desc: &str) {
        let mut m = MethodBuf::new(func);
        let blocks = decode_function(func, self.globals, &self.fn_sigs);

        for (i, block) in blocks.iter().enumerate() {
            if i > 0 {
                m.emit_label(&block.label);
            }
            let next_label = blocks.get(i + 1).map(|b| b.label.as_str());
            for instr in &block.instrs {
                self.emit_instr(&mut m, instr);
            }
            self.emit_terminator(&mut m, &block.term, next_label);
        }

        let _ = writeln!(self.out);
        let _ = writeln!(self.out, ".method {access} {}{desc}", func.name);
        let _ = writeln!(self.out, "    .limit stack {}", m.max_stack);
        let _ = writeln!(self.out, "    .limit locals {}", m.max_locals);
        self.out.push_str(&m.body);
        let _ = writeln!(self.out, ".end method");
    }

    /// Lowers a single decoded Jasmin IR instruction into JVM bytecode lines.
    fn emit_instr(&mut self, m: &mut MethodBuf, instr: &Instr) {
        match instr {
            Instr::Assign { dst, src, ty } => {
                self.load_value(m, src, ty);
                self.store_place(m, dst, ty);
            }
            Instr::Neg { dst, src } => {
                self.load_value(m, src, &Ty::Int);
                m.emit("ineg", 0);
                self.store_place(m, dst, &Ty::Int);
            }
            Instr::Not { dst, src } => {
                self.load_value(m, src, &Ty::Bool);
                m.emit("iconst_1", 1);
                m.emit("ixor", -1);
                self.store_place(m, dst, &Ty::Bool);
            }
            Instr::Arith { op, dst, lhs, rhs } => {
                self.load_value(m, lhs, &Ty::Int);
                self.load_value(m, rhs, &Ty::Int);
                let mnem = match op {
                    TacOp::Add => "iadd",
                    TacOp::Sub => "isub",
                    TacOp::Mul => "imul",
                    TacOp::Div => "idiv",
                    TacOp::Rem => "irem",
                    _ => unreachable!(),
                };
                m.emit(mnem, -1);
                self.store_place(m, dst, &Ty::Int);
            }
            Instr::Compare { op, dst, lhs, rhs, ty } => {
                self.load_value(m, lhs, ty);
                self.load_value(m, rhs, ty);
                if *ty == Ty::Str {
                    m.emit("invokevirtual java/lang/String/equals(Ljava/lang/Object;)Z", -1);
                    if *op == TacOp::Ne {
                        m.emit("iconst_1", 1);
                        m.emit("ixor", -1);
                    }
                } else {
                    let id = self.next_cmp;
                    self.next_cmp += 1;
                    let l_true = format!("CMP_T_{id}");
                    let l_end = format!("CMP_E_{id}");
                    let br = match op {
                        TacOp::Eq => "if_icmpeq",
                        TacOp::Ne => "if_icmpne",
                        TacOp::Lt => "if_icmplt",
                        TacOp::Le => "if_icmple",
                        TacOp::Gt => "if_icmpgt",
                        TacOp::Ge => "if_icmpge",
                        _ => unreachable!(),
                    };
                    m.emit(&format!("{br} {l_true}"), -2);
                    m.emit("iconst_0", 1);
                    m.emit(&format!("goto {l_end}"), 0);
                    m.emit_label(&l_true);
                    m.emit("iconst_1", 0); // same stack height (+1) as iconst_0 branch
                    m.emit_label(&l_end);
                }
                self.store_place(m, dst, &Ty::Bool);
            }
            Instr::Print { val, ty } => {
                m.emit("getstatic java/lang/System/out Ljava/io/PrintStream;", 1);
                self.load_value(m, val, ty);
                m.emit(&format!("invokevirtual java/io/PrintStream/println({})V", ty_desc(ty)), -2);
            }
            Instr::Call { callee, args, ret_ty, dst } => {
                for (arg, ty) in args {
                    self.load_value(m, arg, ty);
                }
                let desc = &self.fn_sigs[callee].0;
                let delta = i32::from(*ret_ty != Ty::Void) - args.len() as i32;
                m.emit(&format!("invokestatic {}/{callee}{desc}", self.class_name), delta);
                if *ret_ty != Ty::Void {
                    match dst {
                        Some(place) => self.store_place(m, place, ret_ty),
                        None => m.emit("pop", -1),
                    }
                }
            }
        }
    }

    /// Emits a basic block's terminator (`goto`, `ifne`/`ifeq`, `return`), eliding redundant fallthrough jumps.
    fn emit_terminator(&mut self, m: &mut MethodBuf, term: &Terminator, next_label: Option<&str>) {
        match term {
            Terminator::Branch(target) => {
                if next_label != Some(target.as_str()) {
                    m.emit(&format!("goto {target}"), 0);
                }
            }
            Terminator::CondBranch { cond, if_true, if_false } => {
                self.load_value(m, cond, &Ty::Bool);
                if next_label == Some(if_false.as_str()) {
                    m.emit(&format!("ifne {if_true}"), -1);
                } else if next_label == Some(if_true.as_str()) {
                    m.emit(&format!("ifeq {if_false}"), -1);
                } else {
                    m.emit(&format!("ifne {if_true}"), -1);
                    m.emit(&format!("goto {if_false}"), 0);
                }
            }
            Terminator::Return(None) => m.emit("return", 0),
            Terminator::Return(Some((val, ty))) => {
                self.load_value(m, val, ty);
                m.emit(if *ty == Ty::Str { "areturn" } else { "ireturn" }, -1);
            }
            Terminator::Unreachable => {}
        }
    }

    /// Emits bytecode to push a literal or [`Place`] value onto the JVM operand stack.
    fn load_value(&mut self, m: &mut MethodBuf, val: &Value, ty: &Ty) {
        match val {
            Value::Int(n) => m.emit(&int_const_insn(*n), 1),
            Value::Bool(b) => m.emit(if *b { "iconst_1" } else { "iconst_0" }, 1),
            Value::Str(s) => m.emit(&format!("ldc \"{}\"", escape_jasmin_str(s)), 1),
            Value::Place(place) => match place {
                Place::Local(name) => {
                    let slot = m.var_slots[name];
                    let op = if *ty == Ty::Str { "aload" } else { "iload" };
                    m.emit(&format!("{op} {slot}"), 1);
                }
                Place::Temp(id) => {
                    let slot = m.temp_slots[*id];
                    let op = if *ty == Ty::Str { "aload" } else { "iload" };
                    m.emit(&format!("{op} {slot}"), 1);
                }
                Place::Global(name) => {
                    m.emit(&format!("getstatic {}/{name} {}", self.class_name, ty_desc(ty)), 1);
                }
            },
        }
    }

    /// Emits bytecode (`istore`/`astore`/`putstatic`) to pop the top stack value into `dst`.
    fn store_place(&mut self, m: &mut MethodBuf, dst: &Place, ty: &Ty) {
        match dst {
            Place::Local(name) => {
                let slot = m.var_slots[name];
                let op = if *ty == Ty::Str { "astore" } else { "istore" };
                m.emit(&format!("{op} {slot}"), -1);
            }
            Place::Temp(id) => {
                let slot = m.temp_slots[*id];
                let op = if *ty == Ty::Str { "astore" } else { "istore" };
                m.emit(&format!("{op} {slot}"), -1);
            }
            Place::Global(name) => {
                m.emit(&format!("putstatic {}/{name} {}", self.class_name, ty_desc(ty)), -1);
            }
        }
    }
}
