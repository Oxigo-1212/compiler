use crate::error::CompileError;
use crate::log::{CompileLog, JsonAtom, LogQuad, LogSymbol};

#[test]
fn serializes_success_log_with_symbols_and_quads() {
    let log = CompileLog::success(
        "test01.upl".into(),
        vec![
            LogSymbol {
                id: "v1".into(),
                name: "x".into(),
                ty: "int".into(),
                scope: "S0".into(),
                line: Some(2),
            },
            LogSymbol {
                id: "v2".into(),
                name: "y".into(),
                ty: "int".into(),
                scope: "S0".into(),
                line: Some(3),
            },
        ],
        vec![
            LogQuad {
                op: "ASSIGN",
                arg1: JsonAtom::Int(2),
                arg2: JsonAtom::Null,
                result: JsonAtom::Str("v1".into()),
            },
            LogQuad {
                op: "PRINT",
                arg1: JsonAtom::Str("hi \"world\"\n".into()),
                arg2: JsonAtom::Null,
                result: JsonAtom::Null,
            },
        ],
    );

    let json = log.to_json();
    assert!(json.contains("\"source\": \"test01.upl\""));
    assert!(json.contains("\"status\": \"success\""));
    assert!(json.contains("\"errors\": []"));
    assert!(json.contains("{\"id\": \"v1\", \"name\": \"x\", \"type\": \"int\", \"scope\": \"S0\", \"line\": 2}"));
    assert!(json.contains("[\"ASSIGN\", 2, null, \"v1\"]"));
    assert!(json.contains("[\"PRINT\", \"hi \\\"world\\\"\\n\", null, null]"));
}

#[test]
fn serializes_failed_log_with_null_tac_and_nullable_line() {
    let log = CompileLog::failed(
        "test02.upl".into(),
        vec![
            CompileError::Resolve {
                line: Some(3),
                col: Some(5),
                message: "unresolved name 'y'".into(),
            },
            CompileError::Type {
                line: None,
                col: None,
                message: "'main' function not found".into(),
            },
        ],
        Some(vec![LogSymbol {
            id: "v1".into(),
            name: "x".into(),
            ty: "int".into(),
            scope: "S0".into(),
            line: Some(2),
        }]),
        None,
    );

    let json = log.to_json();
    assert!(json.contains("\"status\": \"failed\""));
    assert!(json.contains("\"code\": \"SEM\""));
    assert!(json.contains("\"line\": 3"));
    assert!(json.contains("\"line\": null"));
    assert!(json.contains("\"tac\": null"));
}
