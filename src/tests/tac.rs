use crate::symbol::Resolver;
use crate::tac::{Operand, TacGen, TacProgram};
use crate::typeck::{Ty, TypeChecker};

fn compile_to_tac(src: &str) -> TacProgram {
    let lexerdef = crate::lexer_l::lexerdef();
    let lexer = lexerdef.lexer(src);
    let (result, errs) = crate::parser_y::parse(&lexer);
    assert!(errs.is_empty(), "parse errors: {errs:?}");
    let tree = match result { Some(Ok(t)) => t, _ => panic!("AST build failed") };

    let mut resolver = Resolver::new();
    resolver.resolve(&tree);
    assert!(resolver.errors.is_empty(), "resolve errors: {:?}", resolver.errors);

    let mut checker = TypeChecker::new(&resolver);
    checker.check(&tree);
    assert!(checker.errors.is_empty(), "type errors: {:?}", checker.errors);

    TacGen::new(&resolver, &checker).generate(&tree)
}

#[test]
fn expressions_and_precedence() {
    let tac = compile_to_tac(
        "fn main() {
            let a: int = 1 + 2 * 3;
            let b: int = -a;
            let min_i: int = -2147483648;
            let flag: bool = !true;
            print(a + b + min_i);
            print(flag);
        }",
    );
    let f = &tac.functions[0];
    let text = format!("{f}");
    assert!(text.contains("t0 = 2 * 3") && text.contains("t1 = 1 + t0"), "{text}");
    assert!(text.contains("t2 = -a_0") && text.contains("min_i_2 = -2147483648"), "{text}");
    assert!(text.contains("t3 = !true"), "{text}");
    assert_eq!(f.operand_ty(&Operand::Var("flag_3".into()), &tac.globals), Ty::Bool);
}

#[test]
fn short_circuit_and_or() {
    let tac = compile_to_tac(
        "fn main() { let a: bool = true; let b: bool = false; print(a && b); print(a || b); }",
    );
    let text = format!("{}", tac.functions[0]);
    assert!(text.contains("t0 = false\n    ifFalse a_0 goto L0"), "{text}");
    assert!(text.contains("t1 = true\n    if a_0 goto L1"), "{text}");
}

#[test]
fn scope_distinct_variable_names() {
    let tac = compile_to_tac(
        "fn main() { let x: int = 1; { let x: int = 2; print(x); } print(x); }",
    );
    let text = format!("{}", tac.functions[0]);
    assert!(text.contains("x_0 = 1\n    x_1 = 2\n    print x_1\n    print x_0"), "{text}");
}

#[test]
fn single_and_swap_assignment() {
    let tac = compile_to_tac(
        "fn main() { let mut a: int = 1; let mut b: int = 2; a = a + 1; a, b = b, a; print(a); }",
    );
    let text = format!("{}", tac.functions[0]);
    assert!(text.contains("t0 = a_0 + 1\n    a_0 = t0"), "{text}");
    assert!(text.contains("t1 = b_1\n    t2 = a_0\n    a_0 = t1\n    b_1 = t2"), "{text}");
}

#[test]
fn if_else_and_if_without_else() {
    let tac = compile_to_tac(
        "fn pick(c: bool) -> int {
            let x: int = if c { return 0; } else { 1 };
            let b: bool = if c { true };
            if b { print(x); }
            x
        }",
    );
    let f = &tac.functions[0];
    let text = format!("{f}");
    assert!(text.contains("return 0\n    goto L1\nL0:\n    t0 = 1\nL1:"), "{text}");
    assert_eq!(f.temp_types[0], Ty::Int);
    assert!(text.contains("t1 = false\n    ifFalse c_0 goto L2\n    t1 = true\nL2:"), "{text}");
    assert!(text.contains("return x_1"), "{text}");
}

#[test]
fn loops_for_break_and_continue() {
    let tac = compile_to_tac(
        "fn main() {
            let mut sum: int = 0;
            for i in 0 .. 5 {
                if i == 2 { continue; }
                if i == 4 { break; }
                sum = sum + i;
            }
            print(sum);
        }",
    );
    let text = format!("{}", tac.functions[0]);
    assert!(text.contains("L0:\n    t1 = i_1 < t0\n    ifFalse t1 goto L2"), "{text}");
    assert!(text.contains("goto L1") && text.contains("goto L2"), "{text}");
    assert!(text.contains("L1:\n    t5 = i_1 + 1\n    i_1 = t5\n    goto L0\nL2:"), "{text}");
}

#[test]
fn nested_calls_and_lifted_nested_function() {
    let tac = compile_to_tac(
        "fn add(a: int, b: int) -> int { a + b }
         fn main() {
            fn double(n: int) -> int { n * 2 }
            print(add(double(1), double(2)));
        }",
    );
    assert_eq!(tac.functions.len(), 3);
    let text = format!("{}", tac.functions.iter().find(|f| f.name == "main").unwrap());
    assert!(
        text.contains("param 1\n    t0 = call main$double_")
            && text.contains("param 2\n    t1 = call main$double_")
            && text.contains("param t0\n    param t1\n    t2 = call add, 2"),
        "{text}"
    );
}

#[test]
fn do_while_with_continue_and_break() {
    let tac = compile_to_tac(
        "fn main() {
            let mut n: int = 0;
            do {
                n = n + 1;
                if n == 2 { continue; }
                if n == 4 { break; }
                print(n);
            } while n < 10;
        }",
    );
    let text = format!("{}", tac.functions[0]);
    // L0 = start, L1 = cond (`continue` target), L2 = end (`break` target)
    assert!(text.contains("L0:\n    t0 = n_0 + 1"), "{text}");
    assert!(text.contains("goto L1") && text.contains("goto L2"), "{text}");
    assert!(text.contains("L1:\n    t3 = n_0 < 10\n    if t3 goto L0\nL2:"), "{text}");
}

#[test]
fn globals_and_textual_export() {
    let tac = compile_to_tac("const BASE: int = 10; fn main() { print(BASE + 5); }");
    let text = format!("{tac}");
    assert!(text.contains("global g_BASE_0: int") && text.contains("init:\n    g_BASE_0 = 10"), "{text}");
    assert!(text.contains("t0 = g_BASE_0 + 5\n    print t0\n    return"), "{text}");
}
