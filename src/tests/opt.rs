use std::process::Command;

use crate::jasmin::compile_to_class;
use crate::opt::optimize;
use crate::symbol::Resolver;
use crate::tac::{Operand, Quad, TacGen, TacProgram};
use crate::typeck::TypeChecker;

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
    let dir = std::env::temp_dir().join(format!("upl_opt_test_{class_name}_{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("create temp test dir");
    let class_path = dir.join(format!("{class_name}.class"));
    compile_to_class(tac, class_name, &class_path).expect("Jasmin assemble failed");
    let out = Command::new("java").arg("-cp").arg(&dir).arg(class_name).output().expect("run java");
    let _ = std::fs::remove_dir_all(&dir);
    assert!(out.status.success(), "JVM failed:\n{}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).expect("utf-8 stdout")
}

#[test]
fn collapses_05_optimizable_to_print_14() {
    let mut tac = compile_tac(include_str!("../../tests/tac/05_optimizable.upl"));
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
        ("OptSample01", include_str!("../../tests/tac/01_expr_and_swap.upl")),
        ("OptSample02", include_str!("../../tests/tac/02_scopes_and_if.upl")),
        ("OptSample03", include_str!("../../tests/tac/03_loops.upl")),
        ("OptSample04", include_str!("../../tests/tac/04_functions_and_globals.upl")),
        ("OptSample05", include_str!("../../tests/tac/05_optimizable.upl")),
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
        ("OptCseAlg", include_str!("../../tests/opt/01_cse_and_algebra.upl"), "compute", "77\n88\n"),
        ("OptCfgDead", include_str!("../../tests/opt/02_cfg_and_dead_branches.upl"), "classify", "7\n5\n"),
        ("OptLoopsGlob", include_str!("../../tests/opt/03_loops_swap_and_globals.upl"), "fib_and_count", "6\n16\n8\n"),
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
