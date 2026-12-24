mod circular_progress;
mod context_menu;
pub(crate) mod dock_panel;
pub(crate) mod icon;
mod icon_button;
mod keystroke;
pub(crate) mod loading;
mod markdown_view;
mod menu_item;
pub(crate) mod motion;
mod option_pill;
mod overflow_fade;
mod selectable_row;
mod setting_row;
mod setting_text_field;
mod stepper;
mod switch;
mod text_context_menu;
pub(crate) mod text_input;
pub(crate) mod title_bar;
pub mod tokens;
mod tooltip;
mod window_controls;

pub use circular_progress::CircularProgress;
pub(crate) use context_menu::ContextMenuBuilder;
pub use context_menu::{
    calculate_menu_height, compute_context_menu_coords, compute_window_context_menu_coords,
};
pub use icon::{Icon, IconName, IconSize};
pub use icon_button::IconButton;
pub use keystroke::format_keystroke_for_display;
pub(crate) use keystroke::{context as key_context, keystroke_from_gpui};
pub use loading::render_loading_metaball_animation;
pub use markdown_view::{build_inline_styled_text, render_markdown_blocks};
pub use menu_item::MenuItem;
pub(crate) use motion::cursor;
pub use motion::{SMOOTH_SCROLL_DURATION, cubic_ease_out};
pub(crate) use motion::{
    SmoothScrollController, SmoothScrollPhysics, WHEEL_LINE_STEP_PX, calculate_caret_size,
    schedule_vsync_scroll_frame, start_cursor_animation, start_scroll_animation_with_event,
};
pub use option_pill::OptionPill;
pub use overflow_fade::OverflowFade;
pub(crate) use selectable_row::SelectableRow;
pub use setting_row::SettingRow;
pub use setting_text_field::{SettingTextField, SettingTextFieldEvent};
pub use stepper::Stepper;
pub use switch::Switch;
pub(crate) use text_context_menu::{
    TextContextMenuAction, TextContextMenuConfig, TextContextMenuState, clipboard_has_text,
    render_text_context_menu,
};
pub use text_input::TextInput;
pub(crate) use text_input::{TextInputBg, TextInputEvent};
pub use title_bar::WindowTitleBar;
pub use tokens::{ControlHeight, FontSize, LineHeight, Radius, Spacing, SwitchMetrics};
pub use tooltip::Tooltip;
