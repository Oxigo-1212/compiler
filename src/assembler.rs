use std::collections::HashMap;

use crate::tac::{LabelId, Operand, Quad, TacFunction, TacOp, TacProgram};
use crate::typeck::Ty;

const ACC_PUBLIC: u16 = 0x0001;
const ACC_STATIC: u16 = 0x0008;
const ACC_SUPER: u16 = 0x0020;

fn put_u2(out: &mut Vec<u8>, v: u16) { out.extend_from_slice(&v.to_be_bytes()); }
fn put_u4(out: &mut Vec<u8>, v: u32) { out.extend_from_slice(&v.to_be_bytes()); }
fn put_u2s(out: &mut Vec<u8>, vals: &[u16]) { for &v in vals { put_u2(out, v); } }

// ---- Constant Pool (1-indexed, deduplicated; JVMS §4.4) ----

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum CpEntry {
    Utf8(String),
    Integer(i32),
    Class(u16),
    String(u16),
    Fieldref(u16, u16),
    Methodref(u16, u16),
    NameAndType(u16, u16),
}

struct ConstantPool {
    entries: Vec<CpEntry>,
    index: HashMap<CpEntry, u16>,
}

impl ConstantPool {
    fn new() -> Self { Self { entries: Vec::new(), index: HashMap::new() } }

    /// Inserts `entry` if absent and returns its 1-based constant pool index.
    fn add(&mut self, entry: CpEntry) -> u16 {
        if let Some(&idx) = self.index.get(&entry) {
            return idx;
        }
        let idx = (self.entries.len() + 1) as u16;
        self.entries.push(entry.clone());
        self.index.insert(entry, idx);
        idx
    }

    fn utf8(&mut self, s: &str) -> u16 { self.add(CpEntry::Utf8(s.to_string())) }
    fn int(&mut self, v: i32) -> u16 { self.add(CpEntry::Integer(v)) }
    fn class(&mut self, name: &str) -> u16 { let n = self.utf8(name); self.add(CpEntry::Class(n)) }
    fn string(&mut self, s: &str) -> u16 { let u = self.utf8(s); self.add(CpEntry::String(u)) }

    /// Interns `(Class, NameAndType)` pair shared by fieldref and methodref entries.
    fn member(&mut self, class: &str, name: &str, desc: &str) -> (u16, u16) {
        let (c, n, d) = (self.class(class), self.utf8(name), self.utf8(desc));
        (c, self.add(CpEntry::NameAndType(n, d)))
    }

    fn fieldref(&mut self, class: &str, name: &str, desc: &str) -> u16 {
        let (c, nt) = self.member(class, name, desc);
        self.add(CpEntry::Fieldref(c, nt))
    }

    fn methodref(&mut self, class: &str, name: &str, desc: &str) -> u16 {
        let (c, nt) = self.member(class, name, desc);
        self.add(CpEntry::Methodref(c, nt))
    }

    /// Serializes `constant_pool_count` followed by tagged `cp_info` entries (JVMS Table 4.4-A).
    fn write_to(&self, out: &mut Vec<u8>) {
        put_u2(out, (self.entries.len() + 1) as u16);
        for entry in &self.entries {
            match entry {
                CpEntry::Utf8(s) => {
                    // JVM Modified UTF-8 encodes NUL bytes as 0xC0 0x80.
                    let bytes = if s.contains('\0') {
                        s.bytes().fold(Vec::with_capacity(s.len()), |mut v, b| {
                            if b == 0 { v.extend_from_slice(&[0xC0, 0x80]); } else { v.push(b); }
                            v
                        })
                    } else {
                        s.as_bytes().to_vec()
                    };
                    out.push(1);
                    put_u2(out, bytes.len() as u16);
                    out.extend_from_slice(&bytes);
                }
                CpEntry::Integer(v) => { out.push(3); out.extend_from_slice(&v.to_be_bytes()); }
                CpEntry::Class(n) => { out.push(7); put_u2(out, *n); }
                CpEntry::String(u) => { out.push(8); put_u2(out, *u); }
                CpEntry::Fieldref(c, nt) => { out.push(9); put_u2s(out, &[*c, *nt]); }
                CpEntry::Methodref(c, nt) => { out.push(10); put_u2s(out, &[*c, *nt]); }
                CpEntry::NameAndType(n, d) => { out.push(12); put_u2s(out, &[*n, *d]); }
            }
        }
    }
}

/// Maps a UPL type to its JVM field/return descriptor (`I`, `Z`, `Ljava/lang/String;`, `V`).
fn ty_desc(ty: &Ty) -> &'static str {
    match ty { Ty::Int => "I", Ty::Bool => "Z", Ty::Str => "Ljava/lang/String;", _ => "V" }
}

/// Builds the JVM method descriptor; `main` always uses `([Ljava/lang/String;)V`.
fn fn_desc(func: &TacFunction) -> String {
    if func.name == "main" {
        return "([Ljava/lang/String;)V".to_string();
    }
    let params: String = func.params.iter().map(|(_, ty)| ty_desc(ty)).collect();
    format!("({params}){}", ty_desc(&func.ret_ty))
}

// ---- Per-method bytecode buffer, stack tracker, and label backpatcher ----

struct MethodEmitter {
    code: Vec<u8>,
    cur_stack: u16,
    max_stack: u16,
    max_locals: u16,
    var_slots: HashMap<String, u16>,
    temp_slots: Vec<u16>,
    label_offsets: HashMap<LabelId, usize>,
    /// `(patch_pos, branch_opcode_pc, target_label_id)` resolved in Pass 2.
    patches: Vec<(usize, usize, LabelId)>,
}

impl MethodEmitter {
    /// Allocates deterministic local variable slots for params, sorted locals, and temps.
    /// `main` reserves slot 0 for `String[] args`.
    fn new(func: &TacFunction) -> Self {
        let mut var_slots = HashMap::new();
        let mut next = u16::from(func.name == "main");

        for (name, _) in &func.params {
            var_slots.insert(name.clone(), next);
            next += 1;
        }
        let mut locals: Vec<&String> = func.var_types.keys().filter(|k| !var_slots.contains_key(*k)).collect();
        locals.sort();
        for name in locals {
            var_slots.insert(name.clone(), next);
            next += 1;
        }
        let temp_slots: Vec<u16> = (0..func.temp_types.len()).map(|i| next + i as u16).collect();
        next += temp_slots.len() as u16;

        Self {
            code: Vec::new(), cur_stack: 0, max_stack: 0, max_locals: next,
            var_slots, temp_slots, label_offsets: HashMap::new(), patches: Vec::new(),
        }
    }

    /// Updates current operand stack depth by `delta` and records peak `max_stack`.
    fn stack(&mut self, delta: i16) {
        self.cur_stack = self.cur_stack.saturating_add_signed(delta);
        self.max_stack = self.max_stack.max(self.cur_stack);
    }

    fn u1(&mut self, b: u8) { self.code.push(b); }
    fn u2(&mut self, v: u16) { self.code.extend_from_slice(&v.to_be_bytes()); }
    fn i2(&mut self, v: i16) { self.code.extend_from_slice(&v.to_be_bytes()); }

    /// Emits a 3-byte opcode taking a `u2` constant-pool index (`getstatic`, `invoke*`, etc.).
    fn cp_op(&mut self, op: u8, idx: u16, delta: i16) {
        self.u1(op);
        self.u2(idx);
        self.stack(delta);
    }

    /// Loads a constant-pool entry via 2-byte `ldc` (index <= 255) or 3-byte `ldc_w`.
    fn ldc(&mut self, idx: u16) {
        if idx <= 0xFF { self.u1(0x12); self.u1(idx as u8); } // ldc
        else { self.u1(0x13); self.u2(idx); }                 // ldc_w
        self.stack(1);
    }

    /// Pushes a 32-bit integer using the shortest valid JVM encoding (`iconst`/`bipush`/`sipush`/`ldc`).
    fn int_const(&mut self, cp: &mut ConstantPool, n: i32) {
        match n {
            -1 => { self.u1(0x02); self.stack(1); }                                 // iconst_m1
            0..=5 => { self.u1(0x03 + n as u8); self.stack(1); }                    // iconst_0..5
            -128..=127 => { self.u1(0x10); self.u1(n as i8 as u8); self.stack(1); } // bipush
            -32768..=32767 => { self.u1(0x11); self.i2(n as i16); self.stack(1); }  // sipush
            _ => { let idx = cp.int(n); self.ldc(idx); }
        }
    }

    /// Emits a local load or store using 1-byte `_0.._3`, 2-byte indexed, or 4-byte `wide` form.
    fn slot_op(&mut self, slot: u16, is_str: bool, store: bool) {
        let (short_base, wide_op, delta) = match (is_str, store) {
            (false, false) => (0x1A, 0x15, 1),  // iload_0 / iload
            (true, false) => (0x2A, 0x19, 1),   // aload_0 / aload
            (false, true) => (0x3B, 0x36, -1),  // istore_0 / istore
            (true, true) => (0x4B, 0x3A, -1),   // astore_0 / astore
        };
        if slot <= 3 { self.u1(short_base + slot as u8); }
        else if slot <= 0xFF { self.u1(wide_op); self.u1(slot as u8); }
        else { self.u1(0xC4); self.u1(wide_op); self.u2(slot); } // wide
        self.stack(delta);
    }

    /// Branchless boolean negation: `0 ^ 1 = 1`, `1 ^ 1 = 0`.
    fn not(&mut self) {
        self.u1(0x04); self.stack(1);  // iconst_1
        self.u1(0x82); self.stack(-1); // ixor
    }

    /// Pass 1: emits a branch opcode with a `0` placeholder and records it for Pass 2 backpatching.
    fn branch(&mut self, op: u8, target: LabelId) {
        let pc = self.code.len();
        self.u1(op);
        self.patches.push((self.code.len(), pc, target));
        self.i2(0);
    }

    /// Pass 2: fills every recorded branch placeholder with its signed 16-bit relative offset.
    fn patch_labels(&mut self) {
        for &(pos, pc, id) in &self.patches {
            let target = *self.label_offsets.get(&id).unwrap_or_else(|| panic!("undefined TAC label L{id}"));
            let rel = (target as isize - pc as isize) as i16;
            self.code[pos..pos + 2].copy_from_slice(&rel.to_be_bytes());
        }
    }
}

struct CompiledMethod {
    flags: u16,
    name_idx: u16,
    desc_idx: u16,
    max_stack: u16,
    max_locals: u16,
    code: Vec<u8>,
}

// ---- Direct TAC -> JVM .class Assembler (JVMS version 49.0 / Java 5.0) ----

pub struct Assembler<'a> {
    class_name: &'a str,
    cp: ConstantPool,
    globals: &'a [(String, Ty)],
    fn_sigs: HashMap<String, (String, Ty)>,
}

impl<'a> Assembler<'a> {
    /// Translates `program` into a standalone binary JVM `.class` file named `class_name`.
    pub fn assemble(program: &'a TacProgram, class_name: &'a str) -> Vec<u8> {
        let fn_sigs = program
            .functions
            .iter()
            .map(|f| (f.name.clone(), (fn_desc(f), f.ret_ty.clone())))
            .collect();
        let mut asm = Self { class_name, cp: ConstantPool::new(), globals: &program.globals, fn_sigs };

        let this_class = asm.cp.class(class_name);
        let super_class = asm.cp.class("java/lang/Object");
        let code_attr = asm.cp.utf8("Code");
        let fields: Vec<(u16, u16)> = program
            .globals
            .iter()
            .map(|(n, ty)| (asm.cp.utf8(n), asm.cp.utf8(ty_desc(ty))))
            .collect();

        let mut methods = Vec::new();
        if !program.init_quads.is_empty() {
            let clinit = TacFunction {
                name: "<clinit>".into(), params: vec![], ret_ty: Ty::Void,
                var_types: HashMap::new(), temp_types: program.init_temp_types.clone(), quads: vec![],
            };
            methods.push(asm.compile_method(&clinit, &program.init_quads, ACC_STATIC, "()V", true));
        }
        for f in &program.functions {
            let desc = asm.fn_sigs[&f.name].0.clone();
            methods.push(asm.compile_method(f, &f.quads, ACC_PUBLIC | ACC_STATIC, &desc, false));
        }

        // Serialize binary JVMS ClassFile (Chapter 4).
        let mut out = Vec::new();
        put_u4(&mut out, 0xCAFE_BABE); // magic
        put_u2s(&mut out, &[0, 49]);   // minor 0, major 49 (Java 5.0: no StackMapTable required)
        asm.cp.write_to(&mut out);
        // access_flags, this_class, super_class, interfaces_count = 0, fields_count
        put_u2s(&mut out, &[ACC_PUBLIC | ACC_SUPER, this_class, super_class, 0, fields.len() as u16]);
        for (name_idx, desc_idx) in fields {
            // field_info: access_flags, name_index, descriptor_index, attributes_count = 0
            put_u2s(&mut out, &[ACC_PUBLIC | ACC_STATIC, name_idx, desc_idx, 0]);
        }
        put_u2(&mut out, methods.len() as u16);
        for m in methods {
            // method_info header + 1 attribute ("Code")
            put_u2s(&mut out, &[m.flags, m.name_idx, m.desc_idx, 1, code_attr]);
            // Code attribute_length = 12 fixed header/trailer bytes + code_length
            put_u4(&mut out, (12 + m.code.len()) as u32);
            put_u2s(&mut out, &[m.max_stack, m.max_locals]);
            put_u4(&mut out, m.code.len() as u32);
            out.extend_from_slice(&m.code);
            put_u2s(&mut out, &[0, 0]); // exception_table_length = 0, code attributes_count = 0
        }
        put_u2(&mut out, 0); // class attributes_count
        out
    }

    /// Lowers a method's TAC quadruples into bytecode, backpatches branches, and packages metadata.
    fn compile_method(
        &mut self, func: &TacFunction, quads: &[Quad], flags: u16, desc: &str, append_return: bool,
    ) -> CompiledMethod {
        let mut m = MethodEmitter::new(func);
        for q in quads {
            self.lower_quad(&mut m, q, func);
        }
        if append_return { m.u1(0xB1); } // return
        m.patch_labels();
        CompiledMethod {
            flags, name_idx: self.cp.utf8(&func.name), desc_idx: self.cp.utf8(desc),
            max_stack: m.max_stack, max_locals: m.max_locals, code: m.code,
        }
    }

    /// Loads from (`store = false`) or stores into (`store = true`) a temp, local slot, or static global.
    fn access_place(&mut self, m: &mut MethodEmitter, op: &Operand, func: &TacFunction, store: bool) {
        match op {
            Operand::Temp(id) => m.slot_op(m.temp_slots[*id], func.temp_types.get(*id) == Some(&Ty::Str), store),
            Operand::Var(name) => {
                if let Some(&slot) = m.var_slots.get(name) {
                    m.slot_op(slot, func.var_types.get(name) == Some(&Ty::Str), store);
                } else if let Some((_, ty)) = self.globals.iter().find(|(g, _)| g == name) {
                    let fref = self.cp.fieldref(self.class_name, name, ty_desc(ty));
                    let (op, delta) = if store { (0xB3, -1) } else { (0xB2, 1) }; // putstatic / getstatic
                    m.cp_op(op, fref, delta);
                } else {
                    panic!("unknown TAC variable '{name}' in '{}'", func.name);
                }
            }
            _ => panic!("invalid TAC place {op:?}"),
        }
    }

    /// Pushes any value TAC operand (literal, temp, local variable, or global) onto the JVM operand stack.
    fn load(&mut self, m: &mut MethodEmitter, op: &Operand, func: &TacFunction) {
        match op {
            Operand::Int(n) => m.int_const(&mut self.cp, *n),
            Operand::Bool(b) => m.int_const(&mut self.cp, i32::from(*b)),
            Operand::Str(s) => { let idx = self.cp.string(s); m.ldc(idx); }
            Operand::Temp(_) | Operand::Var(_) => self.access_place(m, op, func, false),
            _ => panic!("cannot load non-value operand {op:?}"),
        }
    }

    /// Lowers a single TAC quadruple into JVM bytecode bytes in `m`.
    fn lower_quad(&mut self, m: &mut MethodEmitter, q: &Quad, func: &TacFunction) {
        let (a1, a2, res) = (q.arg1.as_ref(), q.arg2.as_ref(), q.result.as_ref());
        match q.op {
            TacOp::Assign => {
                self.load(m, a1.unwrap(), func);
                self.access_place(m, res.unwrap(), func, true);
            }
            TacOp::Neg | TacOp::Not => {
                self.load(m, a1.unwrap(), func);
                if q.op == TacOp::Neg { m.u1(0x74); } else { m.not(); } // ineg / iconst_1; ixor
                self.access_place(m, res.unwrap(), func, true);
            }
            TacOp::Add | TacOp::Sub | TacOp::Mul | TacOp::Div | TacOp::Rem => {
                self.load(m, a1.unwrap(), func);
                self.load(m, a2.unwrap(), func);
                m.u1(match q.op {
                    TacOp::Add => 0x60, // iadd
                    TacOp::Sub => 0x64, // isub
                    TacOp::Mul => 0x68, // imul
                    TacOp::Div => 0x6C, // idiv
                    TacOp::Rem => 0x70, // irem
                    _ => unreachable!(),
                });
                m.stack(-1);
                self.access_place(m, res.unwrap(), func, true);
            }
            TacOp::Eq | TacOp::Ne | TacOp::Lt | TacOp::Le | TacOp::Gt | TacOp::Ge => {
                let (lhs, rhs) = (a1.unwrap(), a2.unwrap());
                self.load(m, lhs, func);
                self.load(m, rhs, func);
                if func.operand_ty(lhs, self.globals) == Ty::Str {
                    let eq = self.cp.methodref("java/lang/String", "equals", "(Ljava/lang/Object;)Z");
                    m.cp_op(0xB6, eq, -1); // invokevirtual
                    if q.op == TacOp::Ne { m.not(); }
                } else {
                    // Inline 8-byte comparison -> 0 or 1:
                    // +0: if_icmp<op> +7 | +3: iconst_0 | +4: goto +4 | +7: iconst_1
                    m.u1(match q.op {
                        TacOp::Eq => 0x9F, // if_icmpeq
                        TacOp::Ne => 0xA0, // if_icmpne
                        TacOp::Lt => 0xA1, // if_icmplt
                        TacOp::Le => 0xA4, // if_icmple
                        TacOp::Gt => 0xA3, // if_icmpgt
                        TacOp::Ge => 0xA2, // if_icmpge
                        _ => unreachable!(),
                    });
                    m.i2(7);
                    m.stack(-2);
                    m.u1(0x03); // iconst_0
                    m.u1(0xA7); // goto
                    m.i2(4);
                    m.u1(0x04); // iconst_1
                    m.stack(1);
                }
                self.access_place(m, res.unwrap(), func, true);
            }
            TacOp::Label => {
                let Operand::Label(id) = a1.unwrap() else { unreachable!() };
                m.label_offsets.insert(*id, m.code.len());
            }
            TacOp::Goto => {
                let Operand::Label(id) = a1.unwrap() else { unreachable!() };
                m.branch(0xA7, *id); // goto
            }
            TacOp::IfTrue | TacOp::IfFalse => {
                let Operand::Label(id) = a2.unwrap() else { unreachable!() };
                self.load(m, a1.unwrap(), func);
                m.branch(if q.op == TacOp::IfTrue { 0x9A } else { 0x99 }, *id); // ifne / ifeq
                m.stack(-1);
            }
            TacOp::Print => {
                let val = a1.unwrap();
                let out_ref = self.cp.fieldref("java/lang/System", "out", "Ljava/io/PrintStream;");
                m.cp_op(0xB2, out_ref, 1); // getstatic
                self.load(m, val, func);
                let desc = format!("({})V", ty_desc(&func.operand_ty(val, self.globals)));
                let println = self.cp.methodref("java/io/PrintStream", "println", &desc);
                m.cp_op(0xB6, println, -2); // invokevirtual
            }
            TacOp::Param => self.load(m, a1.unwrap(), func),
            TacOp::Call => {
                let Operand::Func(name) = a1.unwrap() else { unreachable!() };
                let Operand::Int(argc) = a2.unwrap() else { unreachable!() };
                let (desc, ret_ty) = self.fn_sigs[name].clone();
                let mref = self.cp.methodref(self.class_name, name, &desc);
                let delta = i16::from(ret_ty != Ty::Void) - *argc as i16;
                m.cp_op(0xB8, mref, delta); // invokestatic
                if ret_ty != Ty::Void {
                    if let Some(dest) = res { self.access_place(m, dest, func, true); }
                    else { m.u1(0x57); m.stack(-1); } // pop unused return value
                }
            }
            TacOp::Return => match a1 {
                None => m.u1(0xB1), // return
                Some(val) => {
                    let is_str = func.operand_ty(val, self.globals) == Ty::Str;
                    self.load(m, val, func);
                    m.u1(if is_str { 0xB0 } else { 0xAC }); // areturn / ireturn
                    m.stack(-1);
                }
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::symbol::Resolver;
    use crate::tac::TacGen;
    use crate::typeck::TypeChecker;
    use std::process::Command;

    fn run_on_jvm(class_name: &str, src: &str) -> String {
        let lexerdef = crate::lexer_l::lexerdef();
        let lexer = lexerdef.lexer(src);
        let (result, errs) = crate::parser_y::parse(&lexer);
        assert!(errs.is_empty(), "parse errors: {errs:?}");
        let tree = match result {
            Some(Ok(t)) => t,
            _ => panic!("AST build failed"),
        };

        let mut resolver = Resolver::new();
        resolver.resolve(&tree);
        assert!(resolver.errors.is_empty(), "resolve errors: {:?}", resolver.errors);

        let mut checker = TypeChecker::new(&resolver);
        checker.check(&tree);
        assert!(checker.errors.is_empty(), "type errors: {:?}", checker.errors);

        let tac = TacGen::new(&resolver, &checker).generate(&tree);
        let bytes = Assembler::assemble(&tac, class_name);

        let dir = std::env::temp_dir().join(format!("upl_jvm_test_{class_name}_{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("create temp test dir");
        let class_file = dir.join(format!("{class_name}.class"));
        std::fs::write(&class_file, &bytes).expect("write .class file");

        let out = Command::new("java")
            .arg("-cp")
            .arg(&dir)
            .arg(class_name)
            .output()
            .expect("failed to execute `java`");

        let _ = std::fs::remove_dir_all(&dir);
        assert!(
            out.status.success(),
            "JVM execution failed for {class_name}:\nstderr:\n{}\nstdout:\n{}",
            String::from_utf8_lossy(&out.stderr),
            String::from_utf8_lossy(&out.stdout),
        );
        String::from_utf8(out.stdout).expect("stdout utf-8")
    }

    #[test]
    fn exec_expr_and_swap() {
        let out = run_on_jvm("TestExprSwap", include_str!("../tests/tac/01_expr_and_swap.upl"));
        assert_eq!(out, "-7\n17\ntrue\ntrue\n");
    }

    #[test]
    fn exec_scopes_and_if() {
        let out = run_on_jvm(
            "TestScopesIf",
            "fn classify(n: int) -> int {
                let x: int = 10;
                {
                    let x: int = n * 2;
                    print(x);
                }
                let sign: int = if n < 0 {
                    return -1;
                } else if n == 0 {
                    0
                } else {
                    1
                };
                let is_big: bool = if n > x { true };
                print(is_big);
                sign
            }
            fn main() {
                print(classify(-5));
                print(classify(0));
                print(classify(25));
            }",
        );
        assert_eq!(out, "-10\n-1\n0\nfalse\n0\n50\ntrue\n1\n");
    }

    #[test]
    fn exec_loops() {
        let out = run_on_jvm("TestLoops", include_str!("../tests/tac/03_loops.upl"));
        // for i in 0..10: odd i <= 7 are 1, 3, 5, 7 -> sum = 16
        // while k > 0: prints 3, 2, 1 (k ends at 0)
        // do { k = k + 1; print(k); } while k < 2: prints 1, 2
        // loop increments sum from 16 to 20, then prints 20
        assert_eq!(out, "3\n2\n1\n1\n2\n20\n");
    }

    #[test]
    fn exec_functions_globals_and_recursion() {
        let out = run_on_jvm(
            "TestFuncsGlobals",
            include_str!("../tests/tac/04_functions_and_globals.upl"),
        );
        // add(double(3)=6, double(4)=8)=14 + OFFSET(100) = 114; fact(5) = 120; CALLS = 1
        assert_eq!(out, "114\n120\n1\n");
    }

    #[test]
    fn exec_large_ints_strings_and_short_circuit() {
        let out = run_on_jvm(
            "TestEdgeCases",
            "static mut HIT: int = 0;
             fn bump() -> bool {
                HIT = HIT + 1;
                true
             }
             fn main() {
                let big: int = 100000;
                let max_i: int = 2147483647;
                let min_i: int = -2147483648;
                print(big + 23456);
                print(max_i);
                print(min_i);

                let s1: str = \"hello\";
                let s2: str = \"hello\";
                let s3: str = \"world\";
                print(s1 == s2);
                print(s1 != s3);
                print(s1 == s3);

                let a: bool = false && bump();
                let b: bool = true || bump();
                print(a);
                print(b);
                print(HIT);
             }",
        );
        assert_eq!(
            out,
            "123456\n2147483647\n-2147483648\ntrue\ntrue\nfalse\nfalse\ntrue\n0\n"
        );
    }
}
