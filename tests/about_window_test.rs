use gpui::{
    AppContext as _, Context, Entity, Focusable, InteractiveElement, IntoElement, Modifiers,
    MouseButton, ParentElement, Point, Render, Styled, TestAppContext, Window, div, px,
};
use inviscid::app::InviscidWindow;
use inviscid::app::about::AboutWindow;
use inviscid::app::commands;
use inviscid::config::AppConfig;
use inviscid::theme::ThemeManager;
use std::cell::Cell;
use std::rc::Rc;

fn init_test_globals(cx: &mut TestAppContext) {
    let config = AppConfig::default().with_theme("Dracula");
    let theme_manager = ThemeManager::from_config(&config);
    cx.update(|cx| {
        cx.set_global(theme_manager);
        cx.set_global(config);
        inviscid::app::actions::bind_default_bindings(cx);
    });
}

#[test]
fn test_about_window_initialization_and_focus() {
    let mut cx = TestAppContext::single();
    init_test_globals(&mut cx);

    let (about, cx) = cx.add_window_view(|_window, cx| AboutWindow::new(cx));
    cx.run_until_parked();

    cx.update(|window, cx| {
        about.update(cx, |about, cx| about.focus(window, cx));
        window.activate_window();
        let handle = about.read(cx).focus_handle(cx);
        assert!(handle.is_focused(window));
    });
}

#[test]
fn test_open_about_window_single_instance_command() {
    let mut cx = TestAppContext::single();
    init_test_globals(&mut cx);

    let (app, cx) = cx.add_window_view(|_window, cx| InviscidWindow::new(cx));
    cx.run_until_parked();

    // Trigger open_about_window first time
    app.update(cx, |_app, cx| {
        commands::open_about_window(cx);
    });
    cx.run_until_parked();

    let handle_1 = cx
        .update(|_window, cx| {
            assert!(cx.has_global::<commands::AboutWindowState>());
            cx.global::<commands::AboutWindowState>().handle
        })
        .expect("About window handle must be registered in GPUI Global");

    // Trigger open_about_window second time -> activates existing window without duplicate creation
    app.update(cx, |_app, cx| {
        commands::open_about_window(cx);
    });
    cx.run_until_parked();

    let handle_2 = cx
        .update(|_window, cx| cx.global::<commands::AboutWindowState>().handle)
        .expect("About window handle must remain valid");

    assert_eq!(
        handle_1, handle_2,
        "Expected singleton about window handle to be reused"
    );
}

struct AboutDragProbeView {
    about: Entity<AboutWindow>,
    bg_mouse_down: Rc<Cell<bool>>,
}

impl Render for AboutDragProbeView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let bg_mouse_down = self.bg_mouse_down.clone();
        div()
            .size_full()
            .on_mouse_down(MouseButton::Left, move |_, _, _| {
                bg_mouse_down.set(true);
            })
            .child(self.about.clone())
    }
}

#[test]
fn test_about_window_buttons_occlude_drag_area_and_handle_click() {
    let mut cx = TestAppContext::single();
    init_test_globals(&mut cx);

    let bg_mouse_down = Rc::new(Cell::new(false));
    let bg_probe = bg_mouse_down.clone();
    let (_probe, vcx) = cx.add_window_view(|_window, cx| AboutDragProbeView {
        about: cx.new(AboutWindow::new),
        bg_mouse_down: bg_probe,
    });
    vcx.run_until_parked();
    assert_eq!(vcx.windows().len(), 1);

    // Clicking the non-button background still reaches the drag container.
    vcx.simulate_click(Point::new(px(20.0), px(20.0)), Modifiers::default());
    vcx.run_until_parked();
    assert!(
        bg_mouse_down.get(),
        "expected background drag area click to reach ancestor"
    );
    bg_mouse_down.set(false);

    // Clicking "Check for Updates" must occlude hitboxes behind it (including Drag).
    let update_pos = vcx
        .debug_bounds("about_update_btn")
        .expect("missing debug_bounds for about_update_btn")
        .center();
    vcx.simulate_click(update_pos, Modifiers::default());
    vcx.run_until_parked();
    assert!(
        !bg_mouse_down.get(),
        "about_update_btn must occlude ancestor drag hitbox"
    );

    // Clicking "OK" must occlude hitboxes behind it and close the About window.
    let ok_pos = vcx
        .debug_bounds("about_ok_btn")
        .expect("missing debug_bounds for about_ok_btn")
        .center();
    vcx.simulate_click(ok_pos, Modifiers::default());
    vcx.run_until_parked();
    assert!(
        !bg_mouse_down.get(),
        "about_ok_btn must occlude ancestor drag hitbox"
    );
    assert!(
        vcx.windows().is_empty(),
        "expected OK button click to close the About window"
    );
}
