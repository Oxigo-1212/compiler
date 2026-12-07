mod display;
mod lower;
mod tac;

pub use tac::{LabelId, Operand, Quad, TacFunction, TacGen, TacOp, TacProgram, TempId};
use tac::lookup_operand_ty;
