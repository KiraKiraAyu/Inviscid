pub(crate) mod editing;
pub(crate) mod html;
pub(crate) mod indent;
pub(crate) mod inline;
pub(crate) mod link;
pub(crate) mod outline;
pub(crate) mod prefix;
pub(crate) mod projection;
pub(crate) mod scanner;
pub(crate) mod structure;
pub(crate) mod table;
pub(crate) mod types;
pub(crate) mod unicode;

#[cfg(test)]
mod tests;

pub(crate) use editing::live_line_prefix_len;
pub use editing::{
    CommitCursorMode, ImageInsertionTarget, LiveBuffer, insert_image_blocks,
    needs_quote_separator_space, resolve_paste_image_target,
};

pub(crate) use indent::*;
pub use inline::{InlinePresentation, InlineTextVariant, parse_inline_spans};
pub(crate) use inline::*;
pub use link::{LinkTarget, classify_link_target};
pub(crate) use link::*;
pub(crate) use outline::*;
pub use outline::{OutlineItem, collect_outline};
pub(crate) use prefix::*;
pub(crate) use projection::*;
pub use scanner::MarkdownScanner;
pub(crate) use scanner::{ScanOptions, is_mermaid_fence, *};
pub use types::BlockKind;
pub(crate) use types::*;
