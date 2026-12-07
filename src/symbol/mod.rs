mod resolve;
mod symbol;

pub use symbol::{Builtin, Res, ResolveError, Resolver, Symbol, SymbolId, SymbolKind};
use symbol::Scope;
