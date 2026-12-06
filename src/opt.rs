use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};

use crate::tac::{LabelId, Operand, Quad, TacOp, TacProgram, TempId};
use crate::typeck::Ty;

/// Assignable TAC storage location (used as key in propagation and liveness sets).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Place {
    Temp(TempId),
    Var(String),
}

impl Place {
    fn from_operand(op: &Operand) -> Option<Self> {
        match op {
            Operand::Temp(id) => Some(Self::Temp(*id)),
            Operand::Var(name) => Some(Self::Var(name.clone())),
            _ => None,
        }
    }

    fn to_operand(&self) -> Operand {
        match self {
            Self::Temp(id) => Operand::Temp(*id),
            Self::Var(name) => Operand::Var(name.clone()),
        }
    }

    fn is_global(&self, globals: &HashSet<String>) -> bool {
        matches!(self, Self::Var(name) if globals.contains(name))
    }
}

/// Optimizes `program` in place (both module global initializers and every function).
pub fn optimize(program: &mut TacProgram) {
    let globals: HashSet<String> = program.globals.iter().map(|(n, _)| n.clone()).collect();

    if !program.init_quads.is_empty() {
        optimize_quads(&mut program.init_quads, &mut program.init_temp_types, None, &globals);
    }
    for func in &mut program.functions {
        optimize_quads(
            &mut func.quads,
            &mut func.temp_types,
            Some((&mut func.var_types, &func.params)),
            &globals,
        );
    }
}

/// Runs all TAC optimization passes to a fixed point, then compacts temp IDs and dead locals.
fn optimize_quads(
    quads: &mut Vec<Quad>,
    temp_types: &mut Vec<Ty>,
    locals: Option<(&mut HashMap<String, Ty>, &[(String, Ty)])>,
    globals: &HashSet<String>,
) {
    loop {
        let mut changed = false;
        changed |= fold_and_simplify(quads);
        changed |= propagate_and_cse(quads, globals);
        changed |= simplify_cfg(quads);
        changed |= liveness_dce(quads, globals);
        if !changed {
            break;
        }
    }
    compact_slots(quads, temp_types, locals);
}

// ---- Pass 1: Constant Folding, Algebraic Simplification, and Branch Folding ----

/// Pass 1: folds constant ops, algebraic identities, self-assignments, and constant branches.
fn fold_and_simplify(quads: &mut Vec<Quad>) -> bool {
    let mut changed = false;
    let mut out = Vec::with_capacity(quads.len());

    for mut q in quads.drain(..) {
        // Drop self-assignments (`x = x`).
        if q.op == TacOp::Assign && q.arg1 == q.result {
            changed = true;
            continue;
        }

        // Fold constant conditional branches (`ifTrue`/`ifFalse` on a boolean literal).
        if matches!(q.op, TacOp::IfTrue | TacOp::IfFalse) {
            if let (Some(Operand::Bool(b)), Some(Operand::Label(target))) = (&q.arg1, &q.arg2) {
                let taken = if q.op == TacOp::IfTrue { *b } else { !*b };
                changed = true;
                if taken {
                    out.push(Quad::goto(*target));
                }
                continue;
            }
        }

        // Try folding unary / binary operations into a direct `Assign`.
        if let Some(dest) = q.result.clone() {
            if let Some(folded) = try_fold_op(q.op, q.arg1.as_ref(), q.arg2.as_ref()) {
                q = Quad::assign(dest, folded);
                changed = true;
            }
        }

        out.push(q);
    }

    *quads = out;
    changed
}

/// Evaluates constant expressions and algebraic identities, returning the replacement RHS.
fn try_fold_op(op: TacOp, a1: Option<&Operand>, a2: Option<&Operand>) -> Option<Operand> {
    match (op, a1, a2) {
        // Unary constant folding (wrapping_neg matches JVM `ineg` on i32::MIN).
        (TacOp::Neg, Some(Operand::Int(n)), None) => Some(Operand::Int(n.wrapping_neg())),
        (TacOp::Not, Some(Operand::Bool(b)), None) => Some(Operand::Bool(!b)),

        // Binary integer constant folding (32-bit wrapping matches JVM `iadd`/`isub`/`imul`/`idiv`/`irem`).
        (TacOp::Add, Some(Operand::Int(a)), Some(Operand::Int(b))) => Some(Operand::Int(a.wrapping_add(*b))),
        (TacOp::Sub, Some(Operand::Int(a)), Some(Operand::Int(b))) => Some(Operand::Int(a.wrapping_sub(*b))),
        (TacOp::Mul, Some(Operand::Int(a)), Some(Operand::Int(b))) => Some(Operand::Int(a.wrapping_mul(*b))),
        (TacOp::Div, Some(Operand::Int(a)), Some(Operand::Int(b))) if *b != 0 => Some(Operand::Int(a.wrapping_div(*b))),
        (TacOp::Rem, Some(Operand::Int(a)), Some(Operand::Int(b))) if *b != 0 => Some(Operand::Int(a.wrapping_rem(*b))),

        // Comparison constant folding.
        (TacOp::Eq, Some(Operand::Int(a)), Some(Operand::Int(b))) => Some(Operand::Bool(a == b)),
        (TacOp::Ne, Some(Operand::Int(a)), Some(Operand::Int(b))) => Some(Operand::Bool(a != b)),
        (TacOp::Lt, Some(Operand::Int(a)), Some(Operand::Int(b))) => Some(Operand::Bool(a < b)),
        (TacOp::Le, Some(Operand::Int(a)), Some(Operand::Int(b))) => Some(Operand::Bool(a <= b)),
        (TacOp::Gt, Some(Operand::Int(a)), Some(Operand::Int(b))) => Some(Operand::Bool(a > b)),
        (TacOp::Ge, Some(Operand::Int(a)), Some(Operand::Int(b))) => Some(Operand::Bool(a >= b)),
        (TacOp::Eq, Some(Operand::Bool(a)), Some(Operand::Bool(b))) => Some(Operand::Bool(a == b)),
        (TacOp::Ne, Some(Operand::Bool(a)), Some(Operand::Bool(b))) => Some(Operand::Bool(a != b)),
        (TacOp::Eq, Some(Operand::Str(a)), Some(Operand::Str(b))) => Some(Operand::Bool(a == b)),
        (TacOp::Ne, Some(Operand::Str(a)), Some(Operand::Str(b))) => Some(Operand::Bool(a != b)),

        // Algebraic identities (safe for all runtime values, including zero).
        (TacOp::Add, Some(x), Some(Operand::Int(0))) | (TacOp::Add, Some(Operand::Int(0)), Some(x)) => Some(x.clone()),
        (TacOp::Sub, Some(x), Some(Operand::Int(0))) => Some(x.clone()),
        (TacOp::Sub, Some(x), Some(y)) if x == y => Some(Operand::Int(0)),
        (TacOp::Mul, Some(x), Some(Operand::Int(1))) | (TacOp::Mul, Some(Operand::Int(1)), Some(x)) => Some(x.clone()),
        (TacOp::Mul, Some(_), Some(Operand::Int(0))) | (TacOp::Mul, Some(Operand::Int(0)), Some(_)) => Some(Operand::Int(0)),
        (TacOp::Div, Some(x), Some(Operand::Int(1))) => Some(x.clone()),
        (TacOp::Rem, Some(_), Some(Operand::Int(1))) => Some(Operand::Int(0)),
        (TacOp::Eq | TacOp::Le | TacOp::Ge, Some(x), Some(y)) if x == y => Some(Operand::Bool(true)),
        (TacOp::Ne | TacOp::Lt | TacOp::Gt, Some(x), Some(y)) if x == y => Some(Operand::Bool(false)),

        _ => None,
    }
}

// ---- Pass 2: Local Constant/Copy Propagation & Local CSE ----

fn is_commutative(op: TacOp) -> bool {
    matches!(op, TacOp::Add | TacOp::Mul | TacOp::Eq | TacOp::Ne)
}

fn is_cse_op(op: TacOp) -> bool {
    matches!(
        op,
        TacOp::Neg | TacOp::Not
            | TacOp::Add | TacOp::Sub | TacOp::Mul | TacOp::Div | TacOp::Rem
            | TacOp::Eq | TacOp::Ne | TacOp::Lt | TacOp::Le | TacOp::Gt | TacOp::Ge
    )
}

/// Removes all propagation and CSE entries invalidated when `def` is overwritten.
fn invalidate_place(
    env: &mut HashMap<Place, Operand>,
    avail: &mut Vec<(TacOp, Operand, Option<Operand>, Place)>,
    def: &Place,
) {
    env.retain(|k, v| k != def && Place::from_operand(v).as_ref() != Some(def));
    avail.retain(|(_, a1, a2, res)| {
        res != def
            && Place::from_operand(a1).as_ref() != Some(def)
            && a2.as_ref().and_then(Place::from_operand).as_ref() != Some(def)
    });
}

fn subst_operand(slot: &mut Option<Operand>, env: &HashMap<Place, Operand>, changed: &mut bool) {
    if let Some(cur) = slot.as_mut() {
        if let Some(place) = Place::from_operand(cur) {
            if let Some(repl) = env.get(&place) {
                if cur != repl {
                    *cur = repl.clone();
                    *changed = true;
                }
            }
        }
    }
}

/// Pass 2: performs basic-block constant/copy propagation and local CSE (including commutative ops).
fn propagate_and_cse(quads: &mut [Quad], globals: &HashSet<String>) -> bool {
    let mut changed = false;
    let mut env: HashMap<Place, Operand> = HashMap::new();
    let mut avail: Vec<(TacOp, Operand, Option<Operand>, Place)> = Vec::new();

    for q in quads.iter_mut() {
        // Basic-block entry: incoming CFG edges invalidate local facts.
        if q.op == TacOp::Label {
            env.clear();
            avail.clear();
            continue;
        }

        // Substitute known constants/copies into operand reads.
        subst_operand(&mut q.arg1, &env, &mut changed);
        subst_operand(&mut q.arg2, &env, &mut changed);

        match q.op {
            TacOp::Goto | TacOp::IfTrue | TacOp::IfFalse | TacOp::Return => {
                // Basic-block terminator.
                env.clear();
                avail.clear();
            }
            TacOp::Call => {
                // Any call may read or mutate any module global.
                env.retain(|k, v| {
                    !k.is_global(globals)
                        && !Place::from_operand(v).is_some_and(|p| p.is_global(globals))
                });
                avail.retain(|(_, a1, a2, res)| {
                    !res.is_global(globals)
                        && !Place::from_operand(a1).is_some_and(|p| p.is_global(globals))
                        && !a2.as_ref().and_then(Place::from_operand).is_some_and(|p| p.is_global(globals))
                });
                if let Some(dest) = q.result.as_ref().and_then(Place::from_operand) {
                    invalidate_place(&mut env, &mut avail, &dest);
                }
            }
            TacOp::Assign => {
                if let (Some(src), Some(dest)) = (q.arg1.clone(), q.result.as_ref().and_then(Place::from_operand)) {
                    invalidate_place(&mut env, &mut avail, &dest);
                    if Place::from_operand(&src).as_ref() != Some(&dest) {
                        env.insert(dest, src);
                    }
                }
            }
            op if is_cse_op(op) => {
                if let (Some(a1), Some(dest)) = (q.arg1.clone(), q.result.as_ref().and_then(Place::from_operand)) {
                    let a2 = q.arg2.clone();
                    // Check if the same pure expression was already computed in this basic block.
                    let hit = avail.iter().find_map(|(prev_op, b1, b2, prev_place)| {
                        let direct = *prev_op == op && *b1 == a1 && *b2 == a2;
                        let commuted = *prev_op == op
                            && is_commutative(op)
                            && matches!((b2, &a2), (Some(b2), Some(a2)) if *b1 == *a2 && *b2 == a1);
                        (direct || commuted).then(|| prev_place.clone())
                    });

                    if let Some(prev) = hit {
                        *q = Quad::assign(dest.to_operand(), prev.to_operand());
                        invalidate_place(&mut env, &mut avail, &dest);
                        if prev != dest {
                            env.insert(dest, prev.to_operand());
                        }
                        changed = true;
                    } else {
                        invalidate_place(&mut env, &mut avail, &dest);
                        // Only record in `avail` if `dest` did not overwrite one of its own inputs (e.g., `x = x + 1`).
                        let reads_dest = Place::from_operand(&a1).as_ref() == Some(&dest)
                            || a2.as_ref().and_then(Place::from_operand).as_ref() == Some(&dest);
                        if !reads_dest {
                            avail.push((op, a1, a2, dest));
                        }
                    }
                }
            }
            _ => {}
        }
    }

    changed
}

// ---- Pass 3: Jump Threading, Fallthrough Removal, Reachability, and Label Stripping ----

/// Pass 3: threads jump/label chains, drops fallthrough jumps and unreachable code, and strips unused labels.
fn simplify_cfg(quads: &mut Vec<Quad>) -> bool {
    let mut changed = false;

    // 1. Thread jump-to-jump and adjacent-label chains (`L1: goto L2` or `L1: L2:`).
    let mut direct: HashMap<LabelId, LabelId> = HashMap::new();
    for i in 0..quads.len() {
        if let (TacOp::Label, Some(Operand::Label(l1))) = (quads[i].op, &quads[i].arg1) {
            if let Some(next) = quads.get(i + 1) {
                match (next.op, &next.arg1) {
                    (TacOp::Label | TacOp::Goto, Some(Operand::Label(l2))) if l1 != l2 => {
                        direct.insert(*l1, *l2);
                    }
                    _ => {}
                }
            }
        }
    }
    let resolve = |mut l: LabelId| -> LabelId {
        let mut seen = HashSet::new();
        while let Some(&next) = direct.get(&l) {
            if !seen.insert(l) {
                break; // Guard against empty infinite loops (`L0: goto L0`).
            }
            l = next;
        }
        l
    };
    for q in quads.iter_mut() {
        let slot = match q.op {
            TacOp::Goto => &mut q.arg1,
            TacOp::IfTrue | TacOp::IfFalse => &mut q.arg2,
            _ => continue,
        };
        if let Some(Operand::Label(id)) = slot.as_mut() {
            let final_id = resolve(*id);
            if final_id != *id {
                *id = final_id;
                changed = true;
            }
        }
    }

    // 2. Remove fallthrough `goto L` immediately followed by `L:`.
    let mut no_fallthrough = Vec::with_capacity(quads.len());
    for i in 0..quads.len() {
        if let (TacOp::Goto, Some(Operand::Label(target))) = (quads[i].op, &quads[i].arg1) {
            if let Some(next) = quads.get(i + 1) {
                if next.op == TacOp::Label && next.arg1 == Some(Operand::Label(*target)) {
                    changed = true;
                    continue;
                }
            }
        }
        no_fallthrough.push(quads[i].clone());
    }
    *quads = no_fallthrough;

    // 3. Drop unreachable quads via BFS from entry instruction 0.
    let n = quads.len();
    if n > 0 {
        let label_pos = build_label_positions(quads);
        let mut reachable = vec![false; n];
        let mut queue = VecDeque::from([0usize]);
        reachable[0] = true;

        while let Some(i) = queue.pop_front() {
            for s in successors(quads, i, &label_pos) {
                if !reachable[s] {
                    reachable[s] = true;
                    queue.push_back(s);
                }
            }
        }

        if reachable.iter().any(|&r| !r) {
            let mut kept = Vec::with_capacity(n);
            for (i, q) in quads.drain(..).enumerate() {
                if reachable[i] {
                    kept.push(q);
                }
            }
            *quads = kept;
            changed = true;
        }
    }

    // 4. Strip labels that no surviving branch or goto targets.
    let mut used_labels = HashSet::new();
    for q in quads.iter() {
        match q.op {
            TacOp::Goto => {
                if let Some(Operand::Label(id)) = q.arg1 {
                    used_labels.insert(id);
                }
            }
            TacOp::IfTrue | TacOp::IfFalse => {
                if let Some(Operand::Label(id)) = q.arg2 {
                    used_labels.insert(id);
                }
            }
            _ => {}
        }
    }
    let before = quads.len();
    quads.retain(|q| !matches!((q.op, &q.arg1), (TacOp::Label, Some(Operand::Label(id))) if !used_labels.contains(id)));
    if quads.len() != before {
        changed = true;
    }

    changed
}

fn build_label_positions(quads: &[Quad]) -> HashMap<LabelId, usize> {
    let mut map = HashMap::new();
    for (i, q) in quads.iter().enumerate() {
        if let (TacOp::Label, Some(Operand::Label(id))) = (q.op, &q.arg1) {
            map.insert(*id, i);
        }
    }
    map
}

/// Returns the CFG successor quad indices of instruction `i`.
fn successors(quads: &[Quad], i: usize, label_pos: &HashMap<LabelId, usize>) -> Vec<usize> {
    let mut out = Vec::with_capacity(2);
    let next = (i + 1 < quads.len()).then_some(i + 1);
    match quads[i].op {
        TacOp::Return => {}
        TacOp::Goto => {
            if let Some(Operand::Label(id)) = quads[i].arg1 {
                if let Some(&pos) = label_pos.get(&id) {
                    out.push(pos);
                }
            }
        }
        TacOp::IfTrue | TacOp::IfFalse => {
            if let Some(Operand::Label(id)) = quads[i].arg2 {
                if let Some(&pos) = label_pos.get(&id) {
                    out.push(pos);
                }
            }
            if let Some(n) = next {
                out.push(n);
            }
        }
        _ => {
            if let Some(n) = next {
                out.push(n);
            }
        }
    }
    out
}

// ---- Pass 4: Global Backward Liveness Analysis & Dead Code Elimination (Dragon Book §9.2) ----

/// Returns `true` if `q` has no observable side effects and cannot trap at runtime.
fn is_pure(q: &Quad) -> bool {
    match q.op {
        TacOp::Assign | TacOp::Neg | TacOp::Not
        | TacOp::Add | TacOp::Sub | TacOp::Mul
        | TacOp::Eq | TacOp::Ne | TacOp::Lt | TacOp::Le | TacOp::Gt | TacOp::Ge => true,
        // Preserve potentially trapping divisions/remainders unless divisor is a non-zero literal.
        TacOp::Div | TacOp::Rem => matches!(q.arg2, Some(Operand::Int(d)) if d != 0),
        _ => false,
    }
}

/// Pass 4: solves backward liveness on the instruction CFG and deletes dead pure stores and unused call targets.
fn liveness_dce(quads: &mut Vec<Quad>, globals: &HashSet<String>) -> bool {
    let n = quads.len();
    if n == 0 {
        return false;
    }

    let label_pos = build_label_positions(quads);
    let succs: Vec<Vec<usize>> = (0..n).map(|i| successors(quads, i, &label_pos)).collect();
    let mut live_in: Vec<HashSet<Place>> = vec![HashSet::new(); n];
    let mut live_out: Vec<HashSet<Place>> = vec![HashSet::new(); n];

    // Solve backward dataflow equations until fixed point:
    //   OUT[i] = union_{s in succ(i)} IN[s]
    //   IN[i]  = use[i] union (OUT[i] - def[i])
    loop {
        let mut iter_changed = false;
        for i in (0..n).rev() {
            let mut out = HashSet::new();
            for &s in &succs[i] {
                out.extend(live_in[s].iter().cloned());
            }
            let mut inn = out.clone();
            if let Some(def) = quads[i].result.as_ref().and_then(Place::from_operand) {
                inn.remove(&def);
            }
            if let Some(p) = quads[i].arg1.as_ref().and_then(Place::from_operand) {
                inn.insert(p);
            }
            if let Some(p) = quads[i].arg2.as_ref().and_then(Place::from_operand) {
                inn.insert(p);
            }
            if inn != live_in[i] || out != live_out[i] {
                live_in[i] = inn;
                live_out[i] = out;
                iter_changed = true;
            }
        }
        if !iter_changed {
            break;
        }
    }

    let mut changed = false;
    let mut kept = Vec::with_capacity(n);
    for (i, mut q) in quads.drain(..).enumerate() {
        if q.op == TacOp::Call {
            // Keep side-effecting call, but drop an unused non-global destination slot.
            if let Some(dest) = q.result.as_ref().and_then(Place::from_operand) {
                if !dest.is_global(globals) && !live_out[i].contains(&dest) {
                    q.result = None;
                    changed = true;
                }
            }
            kept.push(q);
        } else if is_pure(&q) {
            if let Some(dest) = q.result.as_ref().and_then(Place::from_operand) {
                if !dest.is_global(globals) && !live_out[i].contains(&dest) {
                    changed = true;
                    continue;
                }
            }
            kept.push(q);
        } else {
            kept.push(q);
        }
    }
    *quads = kept;
    changed
}

// ---- Post-pass: Temp Renumbering & Dead Local Pruning ----

/// Post-pass: renumbers surviving temps densely (`0..k`) and prunes unreferenced non-parameter locals.
fn compact_slots(
    quads: &mut [Quad],
    temp_types: &mut Vec<Ty>,
    locals: Option<(&mut HashMap<String, Ty>, &[(String, Ty)])>,
) {
    let mut used_temps = BTreeSet::new();
    let mut used_vars = HashSet::new();
    for q in quads.iter() {
        for op in [&q.arg1, &q.arg2, &q.result].into_iter().flatten() {
            match op {
                Operand::Temp(id) => { used_temps.insert(*id); }
                Operand::Var(name) => { used_vars.insert(name.clone()); }
                _ => {}
            }
        }
    }

    let remap: HashMap<TempId, TempId> = used_temps.iter().enumerate().map(|(new_id, &old_id)| (old_id, new_id)).collect();
    *temp_types = used_temps.iter().map(|&old_id| temp_types[old_id].clone()).collect();

    for q in quads.iter_mut() {
        for slot in [&mut q.arg1, &mut q.arg2, &mut q.result] {
            if let Some(Operand::Temp(id)) = slot.as_mut() {
                *id = remap[id];
            }
        }
    }

    if let Some((var_types, params)) = locals {
        let param_names: HashSet<&str> = params.iter().map(|(n, _)| n.as_str()).collect();
        var_types.retain(|name, _| param_names.contains(name.as_str()) || used_vars.contains(name));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assembler::Assembler;
    use crate::symbol::Resolver;
    use crate::tac::TacGen;
    use crate::typeck::TypeChecker;
    use std::process::Command;

    fn compile_tac(src: &str) -> TacProgram {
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
        TacGen::new(&resolver, &checker).generate(&tree)
    }

    fn run_tac_on_jvm(class_name: &str, tac: &TacProgram) -> String {
        let bytes = Assembler::assemble(tac, class_name);
        let dir = std::env::temp_dir().join(format!("upl_opt_test_{class_name}_{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("create temp test dir");
        std::fs::write(dir.join(format!("{class_name}.class")), &bytes).expect("write .class");
        let out = Command::new("java").arg("-cp").arg(&dir).arg(class_name).output().expect("run java");
        let _ = std::fs::remove_dir_all(&dir);
        assert!(out.status.success(), "JVM failed:\n{}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).expect("utf-8 stdout")
    }

    #[test]
    fn collapses_05_optimizable_to_print_14() {
        let mut tac = compile_tac(include_str!("../tests/tac/05_optimizable.upl"));
        let before_quads = tac.functions[0].quads.len();
        optimize(&mut tac);
        let main = &tac.functions[0];

        assert!(main.quads.len() < before_quads);
        assert_eq!(main.quads, vec![Quad::print(Operand::Int(14)), Quad::ret(None)]);
        assert!(main.temp_types.is_empty());
        assert!(main.var_types.is_empty());
        assert_eq!(run_tac_on_jvm("Opt05", &tac), "14\n");
    }

    #[test]
    fn eliminates_common_subexpressions() {
        let mut tac = compile_tac(
            "fn calc(a: int, b: int) -> int {
                let x: int = a + b;
                let y: int = b + a;
                x + y
            }
            fn main() { print(calc(3, 4)); }",
        );
        let before = tac.functions[0].quads.len();
        optimize(&mut tac);
        let after = tac.functions[0].quads.len();

        assert!(after < before, "expected CSE to reduce quads ({before} -> {after})");
        assert_eq!(run_tac_on_jvm("OptCse", &tac), "14\n");
    }

    #[test]
    fn preserves_semantics_across_all_tac_samples() {
        let samples = [
            ("OptSample01", include_str!("../tests/tac/01_expr_and_swap.upl")),
            ("OptSample02", include_str!("../tests/tac/02_scopes_and_if.upl")),
            ("OptSample03", include_str!("../tests/tac/03_loops.upl")),
            ("OptSample04", include_str!("../tests/tac/04_functions_and_globals.upl")),
            ("OptSample05", include_str!("../tests/tac/05_optimizable.upl")),
        ];
        for (name, src) in samples {
            let unopt = compile_tac(src);
            let mut opt = unopt.clone();
            optimize(&mut opt);

            let out_before = run_tac_on_jvm(&format!("{name}Before"), &unopt);
            let out_after = run_tac_on_jvm(&format!("{name}After"), &opt);
            assert_eq!(out_before, out_after, "output mismatch after optimizing {name}");
        }
    }

    #[test]
    fn non_trivial_opt_suite_reduces_quads_and_matches_jvm() {
        let cases = [
            ("OptCseAlg", include_str!("../tests/opt/01_cse_and_algebra.upl"), "compute", "77\n88\n"),
            ("OptCfgDead", include_str!("../tests/opt/02_cfg_and_dead_branches.upl"), "classify", "7\n5\n"),
            ("OptLoopsGlob", include_str!("../tests/opt/03_loops_swap_and_globals.upl"), "fib_and_count", "6\n16\n8\n"),
        ];

        for (cls, src, target_fn, expected_stdout) in cases {
            let unopt = compile_tac(src);
            let mut opt = unopt.clone();
            optimize(&mut opt);

            let before = unopt.functions.iter().find(|f| f.name == target_fn).unwrap();
            let after = opt.functions.iter().find(|f| f.name == target_fn).unwrap();
            assert!(
                after.quads.len() < before.quads.len(),
                "{target_fn}: expected fewer quads ({} -> {})",
                before.quads.len(),
                after.quads.len(),
            );
            assert!(
                after.quads.len() >= 4,
                "{target_fn}: should retain real runtime computation, got {} quads",
                after.quads.len(),
            );
            assert!(
                after.temp_types.len() < before.temp_types.len(),
                "{target_fn}: expected fewer temps ({} -> {})",
                before.temp_types.len(),
                after.temp_types.len(),
            );

            let out_before = run_tac_on_jvm(&format!("{cls}Before"), &unopt);
            let out_after = run_tac_on_jvm(&format!("{cls}After"), &opt);
            assert_eq!(out_before, expected_stdout);
            assert_eq!(out_after, expected_stdout);
        }
    }
}