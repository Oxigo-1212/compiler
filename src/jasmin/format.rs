use crate::typeck::Ty;

pub(super) fn ty_desc(ty: &Ty) -> &'static str {
    match ty {
        Ty::Int => "I",
        Ty::Bool => "Z",
        Ty::Str => "Ljava/lang/String;",
        Ty::Void => "V",
        _ => panic!("unsupported JVM type: {ty:?}"),
    }
}

pub(super) fn fn_desc(params: &[(String, Ty)], ret: &Ty) -> String {
    let mut s = String::from("(");
    for (_, ty) in params {
        s.push_str(ty_desc(ty));
    }
    s.push(')');
    s.push_str(ty_desc(ret));
    s
}

pub(super) fn int_const_insn(n: i32) -> String {
    match n {
        -1 => "iconst_m1".into(),
        0..=5 => format!("iconst_{n}"),
        -128..=127 => format!("bipush {n}"),
        -32768..=32767 => format!("sipush {n}"),
        _ => format!("ldc {n}"),
    }
}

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
