use crate::error::{CompileError, ErrorCode};

#[test]
fn error_code_and_accessors_cover_all_categories() {
    let cases = [
        (CompileError::Lex { line: Some(1), col: Some(2), text: "@".into() }, ErrorCode::Lex, "LEX", Some(1)),
        (CompileError::Parse { line: Some(3), col: Some(4), found: "';'".into() }, ErrorCode::Syn, "SYN", Some(3)),
        (CompileError::AST { line: Some(5), col: Some(1), message: "bad escape".into() }, ErrorCode::Ast, "AST", Some(5)),
        (CompileError::Resolve { line: Some(6), col: Some(2), message: "unresolved".into() }, ErrorCode::Sem, "SEM", Some(6)),
        (CompileError::Type { line: None, col: None, message: "'main' not found".into() }, ErrorCode::Sem, "SEM", None),
        (CompileError::tac(Some(7), "unsupported node"), ErrorCode::Tac, "TAC", Some(7)),
        (CompileError::jvm(None, "constant pool overflow"), ErrorCode::Jvm, "JVM", None),
        (CompileError::opt(None, "opt invariant broken"), ErrorCode::Opt, "OPT", None),
        (CompileError::other("cannot read file"), ErrorCode::Other, "OTH", None),
    ];

    for (err, expected_code, expected_str, expected_line) in cases {
        assert_eq!(err.code(), expected_code);
        assert_eq!(err.code().as_str(), expected_str);
        assert_eq!(err.line(), expected_line);
        assert!(!err.message().is_empty());
    }
}
