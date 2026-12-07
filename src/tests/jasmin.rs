use std::process::Command;

use crate::jasmin::compile_to_class;
use crate::symbol::Resolver;
use crate::tac::TacGen;
use crate::typeck::TypeChecker;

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
    let dir = std::env::temp_dir().join(format!("upl_jasmin_test_{class_name}_{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("create temp test dir");
    let class_path = dir.join(format!("{class_name}.class"));
    let j_path = compile_to_class(&tac, class_name, &class_path).expect("Jasmin assembly failed");
    assert!(j_path.exists(), "expected .j file at {}", j_path.display());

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
    let out = run_on_jvm("TestExprSwap", include_str!("../../tests/tac/01_expr_and_swap.upl"));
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
    let out = run_on_jvm("TestLoops", include_str!("../../tests/tac/03_loops.upl"));
    assert_eq!(out, "3\n2\n1\n1\n2\n20\n");
}

#[test]
fn exec_functions_globals_and_recursion() {
    let out = run_on_jvm(
        "TestFuncsGlobals",
        include_str!("../../tests/tac/04_functions_and_globals.upl"),
    );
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
