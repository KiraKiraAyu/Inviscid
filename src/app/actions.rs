pub(crate) mod defs;
pub(crate) mod handlers;
pub(crate) mod registry;

pub use defs::*;
pub use handlers::register_global_actions;
pub(crate) use handlers::{attach_app_actions, attach_window_chrome_actions};
pub use registry::{KeybindingMeta, apply_configured_keys, bind_default_bindings, keybindings};
pub(crate) use registry::{display_keystroke_for, keymap_generation};
