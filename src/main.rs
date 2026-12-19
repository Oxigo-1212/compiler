mod ast;
mod ast_print;
mod error;
mod log;
mod symbol;
mod typeck;
mod tac;
mod jasmin;
mod opt;
#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};

use error::CompileError;
use log::CompileLog;

use lrlex::{lrlex_mod, DefaultLexeme};
use lrpar::{lrpar_mod, Lexeme, Lexer, NonStreamingLexer};

lrlex_mod!("specs/lexer.l");
lrpar_mod!("specs/parser.y");

const USAGE: &str = "usage: compiler <file.upl> [-o <output>] [-O|--opt] [--ast] [--tac] [--jasmin] [--tokens]
  -o <output>  output .class file path (default: <input_dir>/<ClassName>.class; also writes <ClassName>.j)
  -O, --opt    optimize TAC before printing/assembling
  --ast        print the syntax tree
  --tac        print the three-address code (TAC)
  --jasmin     print the generated Jasmin assembly (.j)
  --tokens     print the token stream instead of parsing";

struct CliOptions {
    input_path: PathBuf,
    output: Option<PathBuf>,
    print_ast: bool,
    print_tac: bool,
    print_jasmin: bool,
    print_tokens: bool,
    optimize: bool,
}

struct OutputPaths {
    source_name: String,
    class_name: String,
    log_path: PathBuf,
    tac_path: PathBuf,
    out_path: PathBuf,
}

/// Prints CLI usage instructions to stderr and exits with code 1.
fn usage() -> ! {
    eprintln!("{USAGE}");
    std::process::exit(1);
}

/// Resolves a lexer token ID to its grammar display name for `--tokens` output.
fn token_name(tok_id: u32) -> &'static str {
    parser_y::token_epp(cfgrammar::TIdx(tok_id)).unwrap_or("?")
}

/// Sanitizes a file stem into a valid JVM class identifier (prefixing `Upl_` if it starts with a digit).
fn sanitize_class_name(raw_stem: &str) -> String {
    let mut name: String = raw_stem
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' })
        .collect();
    if name.is_empty() {
        name = "Main".to_string();
    } else if name.as_bytes()[0].is_ascii_digit() {
        name.insert_str(0, "Upl_");
    }
    name
}

/// Derives `<stem>.log`, `<stem>.tac`, the JVM class name, and the `.class` output path
/// in the same directory as `input_path` (unless `-o` overrides the output path).
fn resolve_output_paths(input_path: &Path, output: Option<&Path>) -> OutputPaths {
    let source_name = input_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("input.upl")
        .to_string();
    let log_path = input_path.with_extension("log");
    let tac_path = input_path.with_extension("tac");

    let (out_path, class_name) = match output {
        Some(out) => {
            let mut p = out.to_path_buf();
            if p.extension().and_then(|e| e.to_str()) != Some("class") {
                p.set_extension("class");
            }
            let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("Main");
            let class_name = sanitize_class_name(stem);
            (p, class_name)
        }
        None => {
            let stem = input_path.file_stem().and_then(|s| s.to_str()).unwrap_or("Main");
            let class_name = sanitize_class_name(stem);
            let dir = input_path.parent().unwrap_or_else(|| Path::new(""));
            (dir.join(format!("{class_name}.class")), class_name)
        }
    };

    OutputPaths { source_name, class_name, log_path, tac_path, out_path }
}

/// Parses command-line flags and the input `.upl` file path into [`CliOptions`].
fn parse_args() -> CliOptions {
    let mut input_path: Option<PathBuf> = None;
    let mut output: Option<PathBuf> = None;
    let mut print_ast = false;
    let mut print_tac = false;
    let mut print_jasmin = false;
    let mut print_tokens = false;
    let mut optimize = false;

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--ast" => print_ast = true,
            "--tac" => print_tac = true,
            "--jasmin" => print_jasmin = true,
            "--tokens" => print_tokens = true,
            "-O" | "--opt" => optimize = true,
            "-o" => output = Some(PathBuf::from(args.next().unwrap_or_else(|| usage()))),
            _ if arg.starts_with('-') => usage(),
            _ if Path::new(&arg).extension() != Some("upl".as_ref()) => usage(),
            _ if input_path.is_none() => input_path = Some(PathBuf::from(arg)),
            _ => usage(),
        }
    }

    CliOptions {
        input_path: input_path.unwrap_or_else(|| usage()),
        output,
        print_ast,
        print_tac,
        print_jasmin,
        print_tokens,
        optimize,
    }
}

/// Executes all compilation phases and returns the structured `CompileLog` plus
/// the loaded source text (empty if the file could not be read).
fn run_pipeline(opts: &CliOptions, paths: &OutputPaths) -> (CompileLog, String) {
    let input = match std::fs::read_to_string(&opts.input_path) {
        Ok(text) => text,
        Err(e) => {
            let err = CompileError::other(format!("{}: {e}", opts.input_path.display()));
            return (CompileLog::failed(paths.source_name.clone(), vec![err], None, None), String::new());
        }
    };

    let lexerdef = lexer_l::lexerdef();
    let lexer = lexerdef.lexer(&input);
    let (result, errs) = parser_y::parse(&lexer);

    let mut errors: Vec<CompileError> = errs
        .iter()
        .map(|e| CompileError::from_lrpar(e, &lexer, &input))
        .collect();

    if !errors.is_empty() {
        return (CompileLog::failed(paths.source_name.clone(), errors, None, None), input);
    }

    let tree = match result {
        Some(Ok(tree)) => tree,
        Some(Err(err)) => {
            if let Some(compile_err) = err.into_compile_error() {
                errors.push(compile_err);
            } else {
                errors.push(CompileError::Parse {
                    line: None,
                    col: None,
                    found: "unrecoverable syntax error".to_string(),
                });
            }
            return (CompileLog::failed(paths.source_name.clone(), errors, None, None), input);
        }
        None => {
            errors.push(CompileError::Parse {
                line: None,
                col: None,
                found: "unrecoverable syntax error".to_string(),
            });
            return (CompileLog::failed(paths.source_name.clone(), errors, None, None), input);
        }
    };

    if opts.print_ast {
        ast_print::print_ast(&tree);
    }

    let mut resolver = symbol::Resolver::new();
    resolver.resolve(&tree);
    errors.extend(resolver.errors.iter().map(|e| CompileError::from_resolve(e, &lexer)));

    let mut checker = typeck::TypeChecker::new(&resolver);
    checker.check(&tree);
    checker.check_main(&tree);
    errors.extend(checker.errors.iter().map(|e| CompileError::from_type(e, &lexer)));

    // Build symbol table before returning so partial symbols are preserved on semantic failure.
    let log_symbols = log::build_symbols(&resolver, &checker, &lexer);
    if !errors.is_empty() {
        return (
            CompileLog::failed(paths.source_name.clone(), errors, Some(log_symbols), None),
            input,
        );
    }

    let mut tac_program = tac::TacGen::new(&resolver, &checker).generate(&tree);
    if opts.optimize {
        opt::optimize(&mut tac_program);
    }
    if opts.print_tac {
        print!("{tac_program}");
    }

    let log_tac = log::build_tac(&tac_program);
    if let Err(e) = std::fs::write(&paths.tac_path, format!("{tac_program}")) {
        errors.push(CompileError::other(format!("{}: {e}", paths.tac_path.display())));
        return (
            CompileLog::failed(paths.source_name.clone(), errors, Some(log_symbols), Some(log_tac)),
            input,
        );
    }

    if opts.print_jasmin {
        print!("{}", jasmin::emit_jasmin(&tac_program, &paths.class_name));
    }

    if opts.output.is_some() || (!opts.print_ast && !opts.print_tac && !opts.print_jasmin) {
        if let Err(e) = jasmin::compile_to_class(&tac_program, &paths.class_name, &paths.out_path) {
            errors.push(CompileError::jvm(None, e));
            return (
                CompileLog::failed(paths.source_name.clone(), errors, Some(log_symbols), Some(log_tac)),
                input,
            );
        }
    }

    (CompileLog::success(paths.source_name.clone(), log_symbols, log_tac), input)
}

/// CLI entry point: handles `--tokens` mode or runs the full compilation pipeline and writes logs/diagnostics.
fn main() {
    let opts = parse_args();

    if opts.print_tokens {
        let input = std::fs::read_to_string(&opts.input_path).unwrap_or_else(|e| {
            eprintln!("{}: {e}", opts.input_path.display());
            std::process::exit(1);
        });
        let lexerdef = lexer_l::lexerdef();
        let lexer = lexerdef.lexer(&input);
        for item in lexer.iter() {
            match item {
                Ok(l) => {
                    let l: DefaultLexeme = l;
                    let name = token_name(l.tok_id());
                    println!("{name:12} {:?}", lexer.span_str(l.span()));
                }
                Err(e) => eprintln!("{}: lex error: {e}", opts.input_path.display()),
            }
        }
        return;
    }

    let paths = resolve_output_paths(&opts.input_path, opts.output.as_deref());
    let (log, input) = run_pipeline(&opts, &paths);

    if let Err(e) = std::fs::write(&paths.log_path, log.to_json()) {
        eprintln!("{}: {e}", paths.log_path.display());
    }

    let display_path = opts.input_path.to_string_lossy();
    for err in &log.errors {
        err.report(&display_path, &input);
    }

    if log.status != "success" {
        std::process::exit(1);
    }
}
