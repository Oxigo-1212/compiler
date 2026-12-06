mod ast;
mod ast_print;
mod error;
mod symbol;
mod typeck;
mod tac;

use error::CompileError;

use lrlex::{lrlex_mod, DefaultLexeme};
use lrpar::{lrpar_mod, Lexeme, Lexer, NonStreamingLexer};

lrlex_mod!("specs/lexer.l");
lrpar_mod!("specs/parser.y");

const USAGE: &str = "usage: compiler <file.upl> [-o <output>] [--ast] [--tac] [--tokens]
  -o <output>  output file name (not used yet: no code generation)
  --ast        print the syntax tree
  --tac        print the three-address code (TAC)
  --tokens     print the token stream instead of parsing";

fn usage() -> ! {
    eprintln!("{USAGE}"); // print the USAGE message for miss input.
    std::process::exit(1);
}

fn token_name(tok_id: u32) -> &'static str {
    parser_y::token_epp(cfgrammar::TIdx(tok_id)).unwrap_or("?")
}

fn main() {
    let mut path: Option<String> = None;
    let mut _output: Option<String> = None;
    let mut print_ast = false;
    let mut print_tac = false;
    let mut print_tokens = false;

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--ast" => print_ast = true,
            "--tac" => print_tac = true,
            "--tokens" => print_tokens = true,
            "-o" => _output = Some(args.next().unwrap_or_else(|| usage())), // if there is missing input for the file compiler file.UPL than this will return the usage above.
            _ if arg.starts_with('-') => usage(),
            _ if std::path::Path::new(&arg).extension() != Some("upl".as_ref()) => usage(),
            _ if path.is_none() => path = Some(arg),
            _ => usage(), // a second source file
        }
    }
    let path = path.unwrap_or_else(|| usage());
    let input = std::fs::read_to_string(&path).unwrap_or_else(|e| {
        eprintln!("{path}: {e}");
        std::process::exit(1);
    });
    let lexerdef = lexer_l::lexerdef();

    if print_tokens {
        let lexer = lexerdef.lexer(&input);
        for item in lexer.iter() {
            match item {
                Ok(l) => { let l: DefaultLexeme = l;
                    let name = token_name(l.tok_id());
                    println!("{name:12} {:?}", lexer.span_str(l.span()));
                }
                Err(e) => eprintln!("{path}: lex error: {e}"),
            }
        }
        return;
    }

    let lexer = lexerdef.lexer(&input);
    let (result, errs) = parser_y::parse(&lexer);
    for e in &errs {
        CompileError::from_lrpar(e, &lexer, &input).report(&path, &input);
    }
    if !errs.is_empty() {
        std::process::exit(1);
    }
    match result {
        Some(Ok(tree)) => {
            if print_ast {
                ast_print::print_ast(&tree);
            }
            let mut resolver = symbol::Resolver::new();
            resolver.resolve(&tree);
            for e in &resolver.errors {
                CompileError::from_resolve(e, &lexer).report(&path, &input);
            }
            if !resolver.errors.is_empty() {
                std::process::exit(1);
            }
            let mut checker = typeck::TypeChecker::new(&resolver);
            checker.check(&tree);
            for e in &checker.errors {
                CompileError::from_type(e, &lexer).report(&path, &input);
            }
            if !checker.errors.is_empty() {
                std::process::exit(1);
            }
            let tac_program = tac::TacGen::new(&resolver, &checker).generate(&tree);
            if print_tac {
                print!("{tac_program}");
            }
            // TODO: code generation; write the result to `_output` (default name undecided).
        }
        Some(Err(err)) => {
            if let Some(compile_err) = err.into_compile_error() {
                compile_err.report(&path, &input);
            }
            std::process::exit(1);
        }
        // Parser gave up (None).
        None => std::process::exit(1),
    }
}
