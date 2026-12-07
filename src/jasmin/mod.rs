mod emit;
mod format;
mod ir;
mod jasmin;

pub use jasmin::{compile_to_class, emit_jasmin};
use jasmin::JasminEmitter;
