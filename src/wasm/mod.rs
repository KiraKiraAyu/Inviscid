//! Unified WebAssembly sandbox substrate for Tree-sitter grammars and Inviscid plugins.

mod engine;
mod protocol;
mod treesitter;
mod wasi;

pub use engine::{PluginRuntime, SandboxLimits};
pub use protocol::ProtocolHostHandler;
pub use treesitter::WasmHost;
pub use wasi::{WasiCommandSpec, WasiMount, WasiMountAccess};
