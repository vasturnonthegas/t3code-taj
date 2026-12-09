//! T1: AppLayout structure, sidebar/right-panel behaviour and the gallery, on the simulated platform.

use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{
    AnyView, AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render,
    TestAppContext, Window, WindowHandle, base::Root, div, point, px, size,
};
use t3_ui::gallery::Gallery;
use t3_ui::layout::{self, AppLayout};
use t3_ui::{ActivePalette as _, ThemeMode, ids};

struct Placeholder(&'static str);

impl Render for Placeholder {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div().child(self.0)
    }
}

fn placeholder(name: &'static str, cx: &mut gpui_kit::App) -> AnyView {
    cx.new(|_| Placeholder(name)).into()
}

fn open_layout(cx: &mut TestAppContext) -> (WindowHandle<Root>, Entity<AppLayout>) {
    cx.update(t3_ui::init);
    let mut layout = None;
    let handle = cx.open_window(size(px(1280.), px(800.)), |window, cx| {
        let sidebar = placeholder("sidebar", cx);
        let main = placeholder("main", cx);
        let panel = placeholder("panel", cx);
        let status = placeholder("status", cx);
        let view = cx.new(|cx| {
            let mut view = AppLayout::new(sidebar, main, window, cx);
            view.set_right_panel(Some(panel), cx);
            view.set_status(Some(status), cx);
            view.set_right_panel_open(true, cx);
            view
        });
        layout = Some(view.clone());
        Root::new(view, window, cx)
    });
    (handle, layout.expect("layout built"))
}

fn rendered_ids(window: &mut Window, cx: &mut gpui_kit::App) -> Vec<String> {
    window.render_frame(cx);
    window
        .elements()
        .iter()
        .filter_map(|element| element.path().last().map(ToString::to_string))
        .collect()
}

#[gpui_kit::test]
fn layout_renders_every_structural_id_once(cx: &mut TestAppContext) {
    let (handle, _) = open_layout(cx);
    cx.update_window(handle.into(), |_, window, cx| {
        let rendered = rendered_ids(window, cx);
        for id in ids::STRUCTURAL {
            assert!(
                rendered.iter().any(|rendered| rendered == id),
                "missing {id}; rendered: {rendered:?}"
            );
        }
        ids::assert_unique(&rendered);
    })
    .unwrap();
}

#[gpui_kit::test]
fn sidebar_and_right_panel_toggle_by_click_and_key(cx: &mut TestAppContext) {
    let (handle, layout) = open_layout(cx);
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(ids::TOGGLE_SIDEBAR, cx);
        window.render_frame(cx);
        assert!(window.try_find(ids::SIDEBAR).is_none());
        window.click(ids::TOGGLE_RIGHT_PANEL, cx);
        window.render_frame(cx);
        assert!(window.try_find(ids::RIGHT_PANEL).is_none());
    })
    .unwrap();
    cx.update(|cx| {
        assert!(!layout.read(cx).sidebar_open());
        assert!(!layout.read(cx).right_panel_open());
    });

    cx.simulate_keystrokes(handle.into(), layout::SIDEBAR_KEYS);
    cx.simulate_keystrokes(handle.into(), layout::RIGHT_PANEL_KEYS);
    cx.update(|cx| {
        assert!(layout.read(cx).sidebar_open());
        assert!(layout.read(cx).right_panel_open());
    });
}

#[gpui_kit::test]
fn dragging_handles_resizes_within_limits(cx: &mut TestAppContext) {
    let (handle, layout) = open_layout(cx);
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        let center = window.find(ids::SIDEBAR_RESIZE).bounds().center();
        window.drag(center, point(center.x + px(60.), center.y), cx);
        let center = window.find(ids::SIDEBAR_RESIZE).bounds().center();
        window.drag(center, point(px(2000.), center.y), cx);
    })
    .unwrap();
    let sidebar = cx.update(|cx| layout.read(cx).sidebar_width());
    assert_eq!(sidebar, layout::SIDEBAR_MAX_WIDTH);

    cx.update_window(handle.into(), |_, window, cx| {
        let center = window.find(ids::RIGHT_PANEL_RESIZE).bounds().center();
        window.drag(center, point(px(1270.), center.y), cx);
    })
    .unwrap();
    let panel = cx.update(|cx| layout.read(cx).right_panel_width());
    assert_eq!(panel, layout::RIGHT_PANEL_MIN_WIDTH);

    // Collapse and re-expand keeps the dragged width.
    cx.update(|cx| layout.update(cx, |layout, cx| layout.toggle_sidebar(cx)));
    cx.update(|cx| layout.update(cx, |layout, cx| layout.toggle_sidebar(cx)));
    let reopened = cx.update(|cx| layout.read(cx).sidebar_width());
    assert_eq!(reopened, layout::SIDEBAR_MAX_WIDTH);
}

#[gpui_kit::test]
fn shrinking_the_window_keeps_the_main_column_visible(cx: &mut TestAppContext) {
    let (handle, layout) = open_layout(cx);
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        let center = window.find(ids::SIDEBAR_RESIZE).bounds().center();
        window.drag(center, point(px(2000.), center.y), cx);
        let center = window.find(ids::RIGHT_PANEL_RESIZE).bounds().center();
        window.drag(center, point(px(0.), center.y), cx);
    })
    .unwrap();

    cx.simulate_window_resize(handle.into(), size(px(800.), px(560.)));
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        let main = window.find(ids::MAIN).bounds();
        let panel = window.find(ids::RIGHT_PANEL).bounds();
        assert!(main.size.width >= px(300.), "main squeezed to {main:?}");
        assert!(panel.right() <= px(800.), "panel overflows: {panel:?}");
        assert_eq!(panel.size.width, layout::RIGHT_PANEL_MIN_WIDTH);
    })
    .unwrap();

    cx.simulate_window_resize(handle.into(), size(px(1280.), px(800.)));
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find(ids::SIDEBAR).bounds().size.width, px(440.));
        assert_eq!(window.find(ids::RIGHT_PANEL).bounds().size.width, px(480.));
    })
    .unwrap();
    cx.update(|cx| assert_eq!(layout.read(cx).right_panel_width(), px(480.)));
}

#[gpui_kit::test]
fn gallery_renders_in_both_themes_with_unique_ids(cx: &mut TestAppContext) {
    cx.update(t3_ui::init);
    let handle = cx.open_window(size(px(1180.), px(900.)), |window, cx| {
        let view = cx.new(|cx| Gallery::new(window, cx));
        Root::new(view, window, cx)
    });
    for (button, mode, dark) in [
        ("gallery.theme-dark", ThemeMode::Dark, true),
        ("gallery.theme-light", ThemeMode::Light, false),
    ] {
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click(button, cx);
            let rendered = rendered_ids(window, cx);
            ids::assert_unique(&rendered);
            for id in [
                "gallery.row-0",
                "gallery.banner-error",
                "gallery.empty",
                "gallery.kbd-palette",
            ] {
                assert!(window.try_find(id).is_some(), "missing {id}");
            }
        })
        .unwrap();
        cx.update(|cx| {
            assert_eq!(t3_ui::theme_mode(cx), mode);
            assert_eq!(cx.palette().is_dark, dark);
        });
    }

    cx.update_window(handle.into(), |_, window, cx| {
        window.click("gallery.row-2", cx);
        window.render_frame(cx);
        assert_eq!(window.find("gallery.row-2").selected(), Some(true));
        assert_eq!(window.find("gallery.row-0").selected(), Some(false));
        window.click("gallery.banner-info.dismiss", cx);
        window.render_frame(cx);
        assert!(window.try_find("gallery.banner-info").is_none());
    })
    .unwrap();
}
