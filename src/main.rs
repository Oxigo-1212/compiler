mod ast;
mod ast_print;
mod error;
mod symbol;
mod typeck;
mod tac;
mod assembler;
mod opt;

use error::CompileError;

use lrlex::{lrlex_mod, DefaultLexeme};
use lrpar::{lrpar_mod, Lexeme, Lexer, NonStreamingLexer};

lrlex_mod!("specs/lexer.l");
lrpar_mod!("specs/parser.y");

const USAGE: &str = "usage: compiler <file.upl> [-o <output>] [-O|--opt] [--ast] [--tac] [--tokens]
  -o <output>  output .class file path (default: <ClassName>.class)
  -O, --opt    optimize TAC before printing/assembling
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

/// Derives the `.class` output path and valid JVM class name from `-o` or the `.upl` filename stem
/// (prefixing `Upl_` when the stem starts with a digit).
fn resolve_output_target(input_path: &str, output: Option<&str>) -> (std::path::PathBuf, String) {
    if let Some(out) = output {
        let mut p = std::path::PathBuf::from(out);
        if p.extension().and_then(|e| e.to_str()) != Some("class") {
            p.set_extension("class");
        }
        let name = p
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("Main")
            .to_string();
        return (p, name);
    }
    let raw_stem = std::path::Path::new(input_path)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Main");
    let mut name: String = raw_stem
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' })
        .collect();
    if name.is_empty() {
        name = "Main".to_string();
    } else if name.as_bytes()[0].is_ascii_digit() {
        name.insert_str(0, "Upl_");
    }
    (std::path::PathBuf::from(format!("{name}.class")), name)
}

fn main() {
    let mut path: Option<String> = None;
    let mut output: Option<String> = None;
    let mut print_ast = false;
    let mut print_tac = false;
    let mut print_tokens = false;
    let mut optimize = false;

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--ast" => print_ast = true,
            "--tac" => print_tac = true,
            "--tokens" => print_tokens = true,
            "-O" | "--opt" => optimize = true,
            "-o" => output = Some(args.next().unwrap_or_else(|| usage())), // if there is missing input for the file compiler file.UPL than this will return the usage above.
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
            let mut checker = typeck::TypeChecker::new(&resolver);
            checker.check(&tree);
            checker.check_main(&tree);
            for e in &checker.errors {
                CompileError::from_type(e, &lexer).report(&path, &input);
            }
            if !resolver.errors.is_empty() || !checker.errors.is_empty() {
                std::process::exit(1);
            }
            let mut tac_program = tac::TacGen::new(&resolver, &checker).generate(&tree);
            if optimize {
                opt::optimize(&mut tac_program);
            }
            if print_tac {
                print!("{tac_program}");
            }
            if output.is_some() || (!print_ast && !print_tac) {
                let (out_path, class_name) = resolve_output_target(&path, output.as_deref());
                let bytes = assembler::Assembler::assemble(&tac_program, &class_name);
                if let Err(e) = std::fs::write(&out_path, bytes) {
                    eprintln!("{}: {e}", out_path.display());
                    std::process::exit(1);
                }
            }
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
