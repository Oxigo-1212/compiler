//! Three-Address Code (TAC) optimizer.
//!
//! Runs optionally (`-O` / `--opt`) between AST-to-TAC lowering (`crate::tac`)
//! and Jasmin bytecode generation (`crate::jasmin`). All transformations mutate
//! [`TacProgram`] in place while preserving observable JVM runtime behavior
//! (including 32-bit wrapping arithmetic and division-by-zero traps).
//!
//! # Pipeline
//!
//! Each function (and the module's global initializer list `init_quads`) is
//! optimized independently by [`optimize_quads`], which runs four passes in a
//! fixed-point loop until a full round makes no changes:
//!
//! 1. [`fold_and_simplify`] — constant folding, algebraic identities,
//!    self-assignment removal, and constant branch folding.
//! 2. [`propagate_and_cse`] — basic-block constant/copy propagation and local
//!    common subexpression elimination (CSE).
//! 3. [`simplify_cfg`] — jump threading, fallthrough jump removal, unreachable
//!    code pruning, and unused label stripping.
//! 4. [`liveness_dce`] — global backward liveness analysis and dead code
//!    elimination.
//!
//! Once converged, [`compact_slots`] runs once to renumber surviving temps
//! densely and prune unreferenced non-parameter locals.
//!

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};

use crate::tac::{LabelId, Operand, Quad, TacOp, TacProgram, TempId};
use crate::typeck::Ty;

/// An assignable TAC storage location, used as the key type in propagation maps
/// (`env`) and liveness sets (`live_in` / `live_out`).
///
/// Unlike [`Operand`], `Place` excludes non-assignable values such as literals,
/// labels, and function names, and implements `Eq + Hash` for map/set lookups.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Place {
    /// A compiler-generated temporary slot (e.g. `t0`, `t1`).
    Temp(TempId),
    /// A named local variable, parameter, or module global.
    Var(String),
}

impl Place {
    /// Extracts a `Place` from an [`Operand`] if it refers to assignable storage.
    ///
    /// Used when inspecting instruction reads and writes in [`propagate_and_cse`]
    /// and [`liveness_dce`]. Returns `None` for literals, labels, and function names.
    fn from_operand(op: &Operand) -> Option<Self> {
        match op {
            Operand::Temp(id) => Some(Self::Temp(*id)),
            Operand::Var(name) => Some(Self::Var(name.clone())),
            _ => None,
        }
    }

    /// Converts this `Place` back into an [`Operand`].
    ///
    /// Used when rewriting instructions (for example, turning a CSE hit into an
    /// `Assign` quad in [`propagate_and_cse`]).
    fn to_operand(&self) -> Operand {
        match self {
            Self::Temp(id) => Operand::Temp(*id),
            Self::Var(name) => Operand::Var(name.clone()),
        }
    }

    /// Returns `true` if this place is a module-level global listed in `globals`.
    ///
    /// Used to enforce conservative behavior around globals: [`propagate_and_cse`]
    /// invalidates global-dependent facts across `Call` instructions, and
    /// [`liveness_dce`] never eliminates stores to globals.
    fn is_global(&self, globals: &HashSet<String>) -> bool {
        matches!(self, Self::Var(name) if globals.contains(name))
    }
}

/// Entry point for the TAC optimizer; optimizes `program` in place.
///
/// Called by the compiler driver (`main.rs`) when `-O` / `--opt` is enabled,
/// immediately before Jasmin bytecode generation.
///
/// Optimizes:
/// - `program.init_quads` (module global initializers for `<clinit>`), if non-empty.
/// - Every `TacFunction` in `program.functions`, including pruning unused local
///   variable metadata while keeping all function parameters intact.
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

/// Fixed-point driver that optimizes a single sequence of TAC quadruples.
///
/// Repeatedly runs Passes 1–4 ([`fold_and_simplify`], [`propagate_and_cse`],
/// [`simplify_cfg`], and [`liveness_dce`]) until an entire round reports no
/// changes. Uses non-short-circuiting `|=` so every pass runs on each iteration,
/// allowing passes to unlock further simplifications for one another.
///
/// After convergence, runs [`compact_slots`] once to densely renumber surviving
/// temporaries and drop unreferenced non-parameter locals.
///
/// # Parameters
/// - `quads`: instruction stream to mutate in place.
/// - `temp_types`: parallel type table indexed by [`TempId`]; compacted at the end.
/// - `locals`: `Some((var_types, params))` for functions, or `None` for `<clinit>`.
/// - `globals`: names of all module globals (treated conservatively across calls and DCE).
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

/// **Pass 1:** Performs local constant folding, algebraic simplification,
/// self-assignment removal, and constant branch folding in a single linear sweep.
///
/// Used to shrink individual instructions into simpler `Assign` or `Goto` quads
/// (or remove them entirely) without needing CFG or dataflow state.
///
/// For each quad, applies in order:
/// 1. Drops self-assignments (`x = x`).
/// 2. Folds `ifTrue`/`ifFalse` on a boolean literal into `goto target` (if taken)
///    or deletes it (if never taken).
/// 3. Calls [`try_fold_op`] to fold unary/binary operations into `dest = <operand>`.
///
/// Returns `true` if any quad was modified or removed.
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

/// Evaluates constant expressions and safe algebraic identities for a single
/// TAC operation, returning the simplified right-hand-side [`Operand`] if it can
/// be reduced.
///
/// Called by [`fold_and_simplify`] for every quad that writes a `result`.
///
/// # Rules & JVM Semantics
/// - **Integer folding:** Uses 32-bit `wrapping_*` arithmetic (`wrapping_neg`,
///   `wrapping_add`, `wrapping_sub`, `wrapping_mul`, `wrapping_div`, `wrapping_rem`)
///   to match JVM `int` semantics (e.g. `i32::MIN.wrapping_neg() == i32::MIN`).
/// - **Trap preservation:** Refuses to fold `Div` / `Rem` when the divisor is `0`,
///   and excludes `0 / x` / `x / x` / `x % x`, preserving runtime `ArithmeticException`.
/// - **Comparisons:** Folds `Eq`, `Ne`, `Lt`, `Le`, `Gt`, `Ge` on `Int`, and
///   `Eq` / `Ne` on `Bool` and `Str`.
/// - **Algebraic identities:** Simplifies `x ± 0`, `x - x`, `x * 1`, `x * 0`,
///   `x / 1`, `x % 1`, and reflexive/irreflexive comparisons (`x == x`, `x < x`, etc.).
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

/// Returns `true` if `op` is commutative (`a op b == b op a`).
///
/// Used by [`propagate_and_cse`] so local CSE treats swapped operands
/// (e.g. `a + b` and `b + a`) as the same expression for `Add`, `Mul`, `Eq`, and `Ne`.
fn is_commutative(op: TacOp) -> bool {
    matches!(op, TacOp::Add | TacOp::Mul | TacOp::Eq | TacOp::Ne)
}

/// Returns `true` if `op` is eligible for local common subexpression elimination (CSE).
///
/// Used by [`propagate_and_cse`] to decide which instructions can be looked up
/// and cached in `avail`. Includes unary `Neg`/`Not`, all arithmetic ops, and all
/// comparisons. `Div` and `Rem` are safe here because CSE only reuses an expression
/// that already executed earlier in the same basic block with unchanged operands
/// (so if it did not trap the first time, it cannot trap the second time).
fn is_cse_op(op: TacOp) -> bool {
    matches!(
        op,
        TacOp::Neg | TacOp::Not
            | TacOp::Add | TacOp::Sub | TacOp::Mul | TacOp::Div | TacOp::Rem
            | TacOp::Eq | TacOp::Ne | TacOp::Lt | TacOp::Le | TacOp::Gt | TacOp::Ge
    )
}

/// Removes all entries from `env` and `avail` that become stale when `def` is overwritten.
///
/// Used by [`propagate_and_cse`] whenever an assignment, CSE op, or `Call` writes
/// to a [`Place`].
///
/// - In `env`, removes both `def -> _` **and** any `_ -> def` entry. Removing
///   value-side references is essential for swaps (e.g. `t = a; a = b; b = t` must
///   invalidate `t -> a` when `a` is written).
/// - In `avail`, removes any cached expression whose result, `arg1`, or `arg2` is `def`.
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

/// Replaces an operand slot in place if it refers to a [`Place`] with a known
/// constant or alias in `env`, setting `*changed = true` on replacement.
///
/// Used by [`propagate_and_cse`] to substitute into `arg1` and `arg2` before
/// processing an instruction's write or control-flow effect.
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

/// **Pass 2:** Performs intra-block (local) constant/copy propagation and local
/// common subexpression elimination (CSE), including commutative operand matching.
///
/// Used to eliminate redundant temporaries, copy chains, and repeated pure
/// computations within each basic block, exposing new constants for
/// [`fold_and_simplify`] on the next fixed-point iteration.
///
/// # How it tracks state
/// - `env`: maps each `Place` to a known literal or equivalent `Place` from an
///   earlier `Assign`.
/// - `avail`: lists expressions `(op, a1, a2, result)` already computed earlier
///   in the current basic block.
/// - Both tables are cleared at basic-block boundaries (`Label` entries and
///   `Goto` / `IfTrue` / `IfFalse` / `Return` terminators).
/// - Across `Call`, entries referencing any module global are evicted (since the
///   callee may mutate globals), while non-global local facts remain valid.
/// - Self-updating expressions (e.g. `x = x + 1`) are not recorded in `avail`
///   because overwriting `x` immediately invalidates its own input.
///
/// Returns `true` if any operand or instruction was rewritten.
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

/// **Pass 3:** Simplifies the instruction-level control-flow graph (CFG).
///
/// Used to clean up redundant jumps and dead blocks—especially those exposed
/// after [`fold_and_simplify`] turns constant conditional branches into `goto`
/// or fallthrough code.
///
/// Applies four cleanups in order:
/// 1. **Jump threading:** collapses `L1: goto L2` and `L1: L2:` chains so jumps
///    target the final destination directly (with a `seen` set to guard against
///    empty infinite-loop cycles like `L0: goto L0`).
/// 2. **Fallthrough jump removal:** deletes `goto L` immediately followed by `L:`.
/// 3. **Reachability pruning:** runs BFS from instruction `0` using
///    [`build_label_positions`] and [`successors`], dropping unreachable quads.
/// 4. **Unused label stripping:** removes any `Label` no longer targeted by a
///    jump, which merges adjacent basic blocks for the next pass iteration.
///
/// Returns `true` if any jump target, quad, or label was changed.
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

/// Builds a lookup table mapping each [`LabelId`] to its index in `quads`.
///
/// Used by [`simplify_cfg`] and [`liveness_dce`] together with [`successors`]
/// to resolve branch and `goto` targets when constructing the instruction-level CFG.
fn build_label_positions(quads: &[Quad]) -> HashMap<LabelId, usize> {
    let mut map = HashMap::new();
    for (i, q) in quads.iter().enumerate() {
        if let (TacOp::Label, Some(Operand::Label(id))) = (q.op, &q.arg1) {
            map.insert(*id, i);
        }
    }
    map
}

/// Returns the CFG successor indices in `quads` reachable directly from instruction `i`.
///
/// Used by [`simplify_cfg`] (for reachability BFS) and [`liveness_dce`] (for
/// backward dataflow propagation):
/// - `Return` → `[]`
/// - `Goto(L)` → `[label_pos[L]]`
/// - `IfTrue` / `IfFalse` → `[label_pos[L], i + 1]` (if `i + 1 < quads.len()`)
/// - All other instructions → `[i + 1]` (if `i + 1 < quads.len()`)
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
///
/// Used by [`liveness_dce`] to decide whether an instruction with a dead
/// non-global result can be safely deleted.
///
/// `Div` and `Rem` are only considered pure when the divisor (`arg2`) is a
/// non-zero integer literal, preserving potential runtime `ArithmeticException`.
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

/// **Pass 4:** Runs global backward liveness analysis (Dragon Book §9.2) over the
/// instruction-level CFG and performs dead code elimination (DCE).
///
/// Used to delete computations whose results are never read before being
/// overwritten or exiting the function—including across branches and loops.
///
/// # Dataflow equations
/// Iterates backward (`n - 1` down to `0`) until a fixed point is reached:
/// - `OUT[i] = union_{s in succ(i)} IN[s]`
/// - `IN[i]  = use[i] union (OUT[i] - def[i])`
///
/// `def[i]` is removed *before* `use[i]` is added so self-updates like `x = x + 1`
/// keep `x` live entering the instruction.
///
/// # Elimination rules
/// - Pure instructions ([`is_pure`]) writing a non-global `dest` not in `OUT[i]`
///   are deleted.
/// - `Call` instructions are always kept (they may have side effects), but an
///   unused non-global `result` is cleared to `None` so the backend emits `pop`
///   instead of allocating a dead local slot.
/// - Writes to module globals and all side-effecting instructions are always kept.
///
/// Returns `true` if any quad was deleted or had its call result cleared.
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

/// **Post-pass:** Renumbers surviving temporaries densely (`0..k`) and prunes
/// unreferenced non-parameter local variables from `var_types`.
///
/// Called once by [`optimize_quads`] after the fixed-point loop converges. Used
/// to minimize the JVM `max_locals` count emitted by the Jasmin backend, which
/// allocates slots based on `temp_types` and `var_types`.
///
/// - Uses a `BTreeSet` so surviving `TempId`s are remapped deterministically in
///   ascending order, and rebuilds `temp_types` to match.
/// - Always retains function parameters in `var_types` (even if unused) so JVM
///   method descriptors and incoming argument slot indices remain valid.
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