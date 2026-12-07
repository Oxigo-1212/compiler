use crate::symbol::{ResolveError, Resolver};
use crate::typeck::{TypeChecker, TypeError};

fn analyze(src: &str) -> (Vec<ResolveError>, Vec<TypeError>) {
    let lexerdef = crate::lexer_l::lexerdef();
    let lexer = lexerdef.lexer(src);
    let (result, errs) = crate::parser_y::parse(&lexer);
    assert!(errs.is_empty(), "parse errors: {errs:?}");
    let tree = match result { Some(Ok(t)) => t, _ => panic!("AST build failed") };

    let mut resolver = Resolver::new();
    resolver.resolve(&tree);
    let mut checker = TypeChecker::new(&resolver);
    checker.check(&tree);
    let ty_errs = checker.errors;
    (resolver.errors, ty_errs)
}

#[test]
fn scope_shadowing_duplicates_and_fn_boundary() {
    // Parameter shadowing + inner-block shadowing
    let (res_errs, ty_errs) = analyze(
        "fn one() -> int { 1 }
         fn f(x: int) -> int {
            let x: int = x + one();
            { let x: int = 2; print(x); }
            x
         }",
    );
    assert!(res_errs.is_empty(), "{res_errs:?}");
    assert!(ty_errs.is_empty(), "{ty_errs:?}");

    // Same-scope duplicate `let`, duplicate params, and outer local capture across fn boundary
    let (res_errs, _) = analyze(
        "fn bad(a: int, a: int) {
            let x: int = 1;
            let x: int = 2;
            fn inner() { print(x); }
            inner();
         }",
    );
    assert_eq!(res_errs.len(), 3, "{res_errs:?}");
}

#[test]
fn init_assign_and_mutability_errors() {
    let (res_errs, ty_errs) = analyze(
        "fn helper() -> int { 1 }
         fn main() {
            let a: int = true;
            let imm: int = 1;
            imm = 2;
            let mut m: int = 1;
            m = false;
            helper() = 3;
            m, m = 1;
         }",
    );
    assert!(res_errs.is_empty(), "{res_errs:?}");
    // init mismatch, immutable assign, assign type mismatch, invalid target, count mismatch
    assert!(ty_errs.len() >= 5, "{ty_errs:?}");
}

#[test]
fn operators_conditions_loops_and_do_while() {
    let (res_errs, ty_errs) = analyze(
        "fn main() {
            let mut i: int = 0;
            do {
                i = i + 1;
                if i == 2 { continue; }
            } while i < 5;
            let min_i: int = -2147483648;
            print(min_i);
         }",
    );
    assert!(res_errs.is_empty(), "{res_errs:?}");
    assert!(ty_errs.is_empty(), "{ty_errs:?}");

    let (res_errs, ty_errs) = analyze(
        "fn main() {
            let _a: int = 1 + true;
            let _b: bool = !1;
            let _c: bool = true < false;
            if 1 {}
            while 0 {}
            do {} while 123;
            for i in 1 {}
            let _d: int = if true { 1 };
            break;
            continue;
         }",
    );
    assert!(res_errs.is_empty(), "{res_errs:?}");
    assert!(ty_errs.len() >= 10, "{ty_errs:?}");
}

#[test]
fn calls_print_arrays_overflow_and_poisoning() {
    let (res_errs, ty_errs) = analyze(
        "fn void_fn() {}
         fn take_int(x: int) -> int { x }
         fn main() {
            let _big: int = 2147483648;
            let _zero: [int, 0] = [1];
            take_int(true);
            take_int(1, 2);
            print();
            print(void_fn());
            // Undeclared `missing` must NOT cause extra cascading type errors:
            let _use_missing: int = missing + 1;
         }",
    );
    assert_eq!(res_errs.len(), 1, "{res_errs:?}");
    // overflow, zero-size array, wrong arg type, wrong arg count, print arity, print void
    assert_eq!(ty_errs.len(), 6, "{ty_errs:?}");
}

#[test]
fn check_main_validation() {
    let check_entry = |src: &str| {
        let lexerdef = crate::lexer_l::lexerdef();
        let lexer = lexerdef.lexer(src);
        let (result, errs) = crate::parser_y::parse(&lexer);
        assert!(errs.is_empty(), "parse errors: {errs:?}");
        let tree = match result { Some(Ok(t)) => t, _ => panic!("AST build failed") };
        let mut resolver = Resolver::new();
        resolver.resolve(&tree);
        let mut checker = TypeChecker::new(&resolver);
        checker.check(&tree);
        checker.check_main(&tree);
        checker.errors
    };

    assert!(check_entry("fn main() {}").is_empty());
    assert_eq!(check_entry("fn helper() {}").len(), 1);
    assert_eq!(check_entry("fn main(x: int) {}").len(), 1);
    assert_eq!(check_entry("fn main() -> int { 0 }").len(), 1);
    assert_eq!(check_entry("fn main(x: int) -> int { x }").len(), 2);
}
