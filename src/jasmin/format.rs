use crate::typeck::Ty;

/// Converts an internal [`Ty`] to its JVM field/method type descriptor (`I`, `Z`, `Ljava/lang/String;`, `V`).
pub(super) fn ty_desc(ty: &Ty) -> &'static str {
    match ty {
        Ty::Int => "I",
        Ty::Bool => "Z",
        Ty::Str => "Ljava/lang/String;",
        Ty::Void => "V",
        _ => panic!("unsupported JVM type: {ty:?}"),
    }
}

/// Builds a JVM method descriptor `(<param_descs>)<ret_desc>` from TAC parameters and return type.
pub(super) fn fn_desc(params: &[(String, Ty)], ret: &Ty) -> String {
    let mut s = String::from("(");
    for (_, ty) in params {
        s.push_str(ty_desc(ty));
    }
    s.push(')');
    s.push_str(ty_desc(ret));
    s
}

/// Selects the most compact JVM instruction (`iconst_*`, `bipush`, `sipush`, or `ldc`) to push `n`.
pub(super) fn int_const_insn(n: i32) -> String {
    match n {
        -1 => "iconst_m1".into(),
        0..=5 => format!("iconst_{n}"),
        -128..=127 => format!("bipush {n}"),
        -32768..=32767 => format!("sipush {n}"),
        _ => format!("ldc {n}"),
    }
}

/// Escapes special characters inside a string literal for Jasmin `ldc "..."` syntax.
pub(super) fn escape_jasmin_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            c => out.push(c),
        }
    }
    out
}
