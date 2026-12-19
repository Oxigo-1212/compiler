use std::collections::HashMap;
use std::fmt::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::tac::{TacFunction, TacProgram};
use crate::typeck::Ty;

use super::format::{fn_desc, ty_desc};

/// Lowers `program` to Jasmin assembly (`<class_name>.j` next to `out_path`) and invokes
/// `jasmin.jar` via `java` to assemble the final `.class` file.
pub fn compile_to_class(
    program: &TacProgram,
    class_name: &str,
    out_path: &Path,
) -> Result<PathBuf, String> {
    let jasmin_text = emit_jasmin(program, class_name);
    let out_dir = out_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));

    let j_path = out_dir.join(format!("{class_name}.j"));
    std::fs::write(&j_path, &jasmin_text)
        .map_err(|e| format!("failed to write Jasmin file '{}': {e}", j_path.display()))?;

    let jar = find_jasmin_jar()?;
    let output = Command::new("java")
        .arg("-jar")
        .arg(&jar)
        .arg("-d")
        .arg(out_dir)
        .arg(&j_path)
        .output()
        .map_err(|e| format!("failed to run 'java -jar {}': {e}", jar.display()))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        return Err(format!("jasmin failed for '{}':\n{stderr}{stdout}", j_path.display()));
    }

    // If `-o` named a different file stem than `class_name`, move the generated `.class`.
    let generated = out_dir.join(format!("{class_name}.class"));
    if generated != out_path && generated.exists() {
        std::fs::rename(&generated, out_path)
            .map_err(|e| format!("failed to move '{}' to '{}': {e}", generated.display(), out_path.display()))?;
    }

    Ok(j_path)
}

/// Lowers a `TacProgram` into textual Jasmin assembly (`.j`).
pub fn emit_jasmin(program: &TacProgram, class_name: &str) -> String {
    let mut emitter = JasminEmitter::new(program, class_name);
    emitter.emit_program(program)
}

/// Locates `jasmin.jar` via `JASMIN_JAR`, `tools/jasmin.jar`, or the crate manifest directory.
fn find_jasmin_jar() -> Result<PathBuf, String> {
    if let Ok(env_path) = std::env::var("JASMIN_JAR") {
        let p = PathBuf::from(env_path);
        if p.exists() {
            return Ok(p);
        }
    }
    let local = PathBuf::from("tools/jasmin.jar");
    if local.exists() {
        return Ok(local);
    }
    let manifest_jar = Path::new(env!("CARGO_MANIFEST_DIR")).join("tools/jasmin.jar");
    if manifest_jar.exists() {
        return Ok(manifest_jar);
    }
    Err("jasmin.jar not found (expected tools/jasmin.jar or JASMIN_JAR env var)".to_string())
}

pub(super) struct JasminEmitter<'a> {
    pub(super) class_name: &'a str,
    pub(super) globals: &'a [(String, Ty)],
    pub(super) fn_sigs: HashMap<String, (String, Ty)>, // fn_name -> (jvm_desc, ret_ty)
    pub(super) out: String,
    pub(super) next_cmp: usize,
}

impl<'a> JasminEmitter<'a> {
    /// Initializes an emitter and precomputes JVM method descriptors for all functions in `program`.
    pub(super) fn new(program: &'a TacProgram, class_name: &'a str) -> Self {
        let fn_sigs = program
            .functions
            .iter()
            .map(|f| {
                let desc = if f.name == "main" {
                    "([Ljava/lang/String;)V".to_string()
                } else {
                    fn_desc(&f.params, &f.ret_ty)
                };
                (f.name.clone(), (desc, f.ret_ty.clone()))
            })
            .collect();
        Self {
            class_name,
            globals: &program.globals,
            fn_sigs,
            out: String::new(),
            next_cmp: 0,
        }
    }

    /// Emits the complete Jasmin class file (header, static fields, `<clinit>`, and methods).
    pub(super) fn emit_program(&mut self, program: &TacProgram) -> String {
        let _ = writeln!(self.out, ".class public {}", self.class_name);
        let _ = writeln!(self.out, ".super java/lang/Object");

        if !program.globals.is_empty() {
            let _ = writeln!(self.out);
            for (name, ty) in &program.globals {
                let _ = writeln!(self.out, ".field public static {name} {}", ty_desc(ty));
            }
        }

        if !program.init_quads.is_empty() {
            let clinit = TacFunction {
                name: "<clinit>".into(),
                params: vec![],
                ret_ty: Ty::Void,
                var_types: HashMap::new(),
                var_symbols: HashMap::new(),
                temp_types: program.init_temp_types.clone(),
                quads: program.init_quads.clone(),
            };
            self.emit_method(&clinit, "static", "()V");
        }

        for func in &program.functions {
            let desc = self.fn_sigs[&func.name].0.clone();
            self.emit_method(func, "public static", &desc);
        }

        std::mem::take(&mut self.out)
    }
}
