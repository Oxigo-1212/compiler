use std::collections::HashMap;

use crate::tac::{Operand, TacFunction, TacOp};
use crate::typeck::Ty;

pub(super) enum Place {
    Local(String),
    Global(String),
    Temp(usize),
}

pub(super) enum Value {
    Int(i32),
    Bool(bool),
    Str(String),
    Place(Place),
}

pub(super) enum Instr {
    Assign { dst: Place, src: Value, ty: Ty },
    Neg { dst: Place, src: Value },
    Not { dst: Place, src: Value },
    Arith { op: TacOp, dst: Place, lhs: Value, rhs: Value },
    Compare { op: TacOp, dst: Place, lhs: Value, rhs: Value, ty: Ty },
    Print { val: Value, ty: Ty },
    Call { callee: String, args: Vec<(Value, Ty)>, ret_ty: Ty, dst: Option<Place> },
}

pub(super) enum Terminator {
    Branch(String),
    CondBranch { cond: Value, if_true: String, if_false: String },
    Return(Option<(Value, Ty)>),
    Unreachable,
}

pub(super) struct BasicBlock {
    pub(super) label: String,
    pub(super) instrs: Vec<Instr>,
    pub(super) term: Terminator,
}

/// Decodes a flat Dragon Book §6.2 quadruple stream into explicit basic blocks
/// with typed instructions, grouped call arguments, and resolved storage places.
pub(super) fn decode_function(
    func: &TacFunction,
    globals: &[(String, Ty)],
    fn_sigs: &HashMap<String, (String, Ty)>,
) -> Vec<BasicBlock> {
    let mut blocks = Vec::new();
    let mut label = String::from("entry");
    let mut instrs = Vec::new();
    let mut pending_args: Vec<(Value, Ty)> = Vec::new();
    let mut in_block = true;
    let mut next_synth = 0usize;

    for q in &func.quads {
        if q.op == TacOp::Label {
            let target = expect_label(q.arg1.as_ref());
            if in_block {
                blocks.push(BasicBlock {
                    label,
                    instrs,
                    term: Terminator::Branch(target.clone()),
                });
            }
            label = target;
            instrs = Vec::new();
            in_block = true;
            continue;
        }

        if !in_block {
            label = format!("dead_{next_synth}");
            next_synth += 1;
            instrs = Vec::new();
            in_block = true;
        }

        let (a1, a2, res) = (q.arg1.as_ref(), q.arg2.as_ref(), q.result.as_ref());
        match q.op {
            TacOp::Goto => {
                let target = expect_label(a1);
                blocks.push(BasicBlock { label, instrs, term: Terminator::Branch(target) });
                label = String::new();
                instrs = Vec::new();
                in_block = false;
            }
            TacOp::IfTrue | TacOp::IfFalse => {
                let cond = decode_value(a1.unwrap(), func);
                let target = expect_label(a2);
                let cont = format!("cont_{next_synth}");
                next_synth += 1;
                let term = if q.op == TacOp::IfTrue {
                    Terminator::CondBranch { cond, if_true: target, if_false: cont.clone() }
                } else {
                    Terminator::CondBranch { cond, if_true: cont.clone(), if_false: target }
                };
                blocks.push(BasicBlock { label, instrs, term });
                label = cont;
                instrs = Vec::new();
            }
            TacOp::Return => {
                let ret_val = a1.map(|op| (decode_value(op, func), func.operand_ty(op, globals)));
                blocks.push(BasicBlock { label, instrs, term: Terminator::Return(ret_val) });
                label = String::new();
                instrs = Vec::new();
                in_block = false;
            }
            TacOp::Param => {
                let op = a1.unwrap();
                pending_args.push((decode_value(op, func), func.operand_ty(op, globals)));
            }
            TacOp::Call => {
                let Operand::Func(callee) = a1.unwrap() else { unreachable!() };
                let Operand::Int(argc) = a2.unwrap() else { unreachable!() };
                let start = pending_args.len().saturating_sub(*argc as usize);
                let args = pending_args.drain(start..).collect();
                let ret_ty = fn_sigs[callee].1.clone();
                let dst = (ret_ty != Ty::Void)
                    .then(|| res.map(|r| decode_place(r, func)))
                    .flatten();
                instrs.push(Instr::Call { callee: callee.clone(), args, ret_ty, dst });
            }
            TacOp::Assign => {
                let src_op = a1.unwrap();
                let ty = func.operand_ty(src_op, globals);
                instrs.push(Instr::Assign {
                    dst: decode_place(res.unwrap(), func),
                    src: decode_value(src_op, func),
                    ty,
                });
            }
            TacOp::Neg => instrs.push(Instr::Neg {
                dst: decode_place(res.unwrap(), func),
                src: decode_value(a1.unwrap(), func),
            }),
            TacOp::Not => instrs.push(Instr::Not {
                dst: decode_place(res.unwrap(), func),
                src: decode_value(a1.unwrap(), func),
            }),
            TacOp::Add | TacOp::Sub | TacOp::Mul | TacOp::Div | TacOp::Rem => {
                instrs.push(Instr::Arith {
                    op: q.op,
                    dst: decode_place(res.unwrap(), func),
                    lhs: decode_value(a1.unwrap(), func),
                    rhs: decode_value(a2.unwrap(), func),
                });
            }
            TacOp::Eq | TacOp::Ne | TacOp::Lt | TacOp::Le | TacOp::Gt | TacOp::Ge => {
                let lhs_op = a1.unwrap();
                let ty = func.operand_ty(lhs_op, globals);
                instrs.push(Instr::Compare {
                    op: q.op,
                    dst: decode_place(res.unwrap(), func),
                    lhs: decode_value(lhs_op, func),
                    rhs: decode_value(a2.unwrap(), func),
                    ty,
                });
            }
            TacOp::Print => {
                let op = a1.unwrap();
                let ty = func.operand_ty(op, globals);
                instrs.push(Instr::Print { val: decode_value(op, func), ty });
            }
            TacOp::Label => unreachable!("handled above"),
        }
    }

    if in_block {
        let term = if func.ret_ty == Ty::Void {
            Terminator::Return(None)
        } else {
            Terminator::Unreachable
        };
        blocks.push(BasicBlock { label, instrs, term });
    }

    blocks
}

/// Extracts a TAC label operand as `"L<id>"`, panicking if missing or non-label.
fn expect_label(op: Option<&Operand>) -> String {
    match op {
        Some(Operand::Label(id)) => format!("L{id}"),
        other => panic!("expected TAC label operand, got {other:?}"),
    }
}

/// Resolves a TAC `Temp` or `Var` operand into a Jasmin [`Place`] (`Temp`, `Local`, or `Global`).
fn decode_place(op: &Operand, func: &TacFunction) -> Place {
    match op {
        Operand::Temp(id) => Place::Temp(*id),
        Operand::Var(name) => {
            if func.var_types.contains_key(name) {
                Place::Local(name.clone())
            } else {
                Place::Global(name.clone())
            }
        }
        other => panic!("invalid TAC place {other:?}"),
    }
}

/// Decodes a TAC literal, temp, or variable operand into a typed Jasmin [`Value`].
fn decode_value(op: &Operand, func: &TacFunction) -> Value {
    match op {
        Operand::Int(n) => Value::Int(*n),
        Operand::Bool(b) => Value::Bool(*b),
        Operand::Str(s) => Value::Str(s.clone()),
        Operand::Temp(_) | Operand::Var(_) => Value::Place(decode_place(op, func)),
        other => panic!("cannot load non-value operand {other:?}"),
    }
}
