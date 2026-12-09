//! App frame: title bar, resizable sidebar | main | optional resizable right panel, status bar.
//!
//! Sizes live in memory on the `AppLayout` entity; collapsing keeps the width for re-expansion.
//! Slots are not `AnyView::cached`: in gpui-pre 0.3.16 a reused cached view replays hitboxes but
//! not its AccessKit nodes, so its subtree vanishes from the accessibility tree (and the driver).

use crate::blocks::IconButton;
use crate::ids;
use crate::metrics::{STATUS_BAR_HEIGHT, TEXT_MD, TITLE_BAR_HEIGHT};
use crate::theme::{ActivePalette as _, follow_system_appearance};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::{IconName, TitleBar};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyView, App, Context, DragMoveEvent, FocusHandle, FontWeight, KeyBinding, Pixels, Role,
    SharedString, Subscription, TitlebarOptions, Window, WindowOptions, actions, div, point, px,
    size,
};

actions!(tern_layout, [ToggleSidebar, ToggleRightPanel]);

const KEY_CONTEXT: &str = "AppLayout";
pub const SIDEBAR_KEYS: &str = "cmd-b";
pub const RIGHT_PANEL_KEYS: &str = "cmd-alt-b";

pub const SIDEBAR_DEFAULT_WIDTH: Pixels = px(256.);
pub const SIDEBAR_MIN_WIDTH: Pixels = px(208.);
pub const SIDEBAR_MAX_WIDTH: Pixels = px(440.);
pub const RIGHT_PANEL_DEFAULT_WIDTH: Pixels = px(380.);
pub const RIGHT_PANEL_MIN_WIDTH: Pixels = px(280.);
pub const RIGHT_PANEL_MAX_WIDTH: Pixels = px(720.);
/// The main column never shrinks below this while dragging a divider.
pub const MAIN_MIN_WIDTH: Pixels = px(360.);
/// Room for the macOS traffic lights at the left of the title bar.
const TRAFFIC_LIGHT_INSET: Pixels = px(76.);
const HANDLE_WIDTH: Pixels = px(6.);

pub(crate) fn init(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new(SIDEBAR_KEYS, ToggleSidebar, Some(KEY_CONTEXT)),
        KeyBinding::new(RIGHT_PANEL_KEYS, ToggleRightPanel, Some(KEY_CONTEXT)),
    ]);
}

/// Window options for a window whose root is an `AppLayout`: transparent macOS title bar with
/// inset traffic lights, the layout owning drag and double-click, and a sane minimum size.
pub fn window_options() -> WindowOptions {
    WindowOptions {
        titlebar: Some(TitlebarOptions {
            title: Some(crate::PRODUCT_NAME.into()),
            appears_transparent: true,
            traffic_light_position: Some(point(px(14.), px(13.))),
        }),
        app_owns_titlebar_drag: true,
        window_min_size: Some(size(px(720.), px(480.))),
        ..TitleBar::window_options()
    }
}

struct SidebarResize;
struct RightPanelResize;
struct ResizeGhost;

impl Render for ResizeGhost {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

pub struct AppLayout {
    sidebar: AnyView,
    main: AnyView,
    right_panel: Option<AnyView>,
    status: Option<AnyView>,
    title: SharedString,
    sidebar_open: bool,
    sidebar_width: Pixels,
    right_panel_open: bool,
    right_panel_width: Pixels,
    focus_handle: FocusHandle,
    _appearance: Subscription,
    _focus_lost: Subscription,
}

impl AppLayout {
    pub fn new(
        sidebar: AnyView,
        main: AnyView,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle, cx);
        // When focus drops to nothing (a closed menu, a hidden terminal), the layout takes it so
        // its keys and the window's actions keep working.
        let focus_lost = cx.on_focus_lost(window, |this: &mut Self, window, cx| {
            window.focus(&this.focus_handle, cx)
        });
        Self {
            sidebar,
            main,
            right_panel: None,
            status: None,
            title: crate::PRODUCT_NAME.into(),
            sidebar_open: true,
            sidebar_width: SIDEBAR_DEFAULT_WIDTH,
            right_panel_open: false,
            right_panel_width: RIGHT_PANEL_DEFAULT_WIDTH,
            focus_handle,
            _appearance: follow_system_appearance(window, cx),
            _focus_lost: focus_lost,
        }
    }

    pub fn set_main(&mut self, main: AnyView, cx: &mut Context<Self>) {
        self.main = main;
        cx.notify();
    }

    /// Content for the right panel; `None` removes the panel and its toggle.
    pub fn set_right_panel(&mut self, panel: Option<AnyView>, cx: &mut Context<Self>) {
        self.right_panel = panel;
        cx.notify();
    }

    pub fn set_status(&mut self, status: Option<AnyView>, cx: &mut Context<Self>) {
        self.status = status;
        cx.notify();
    }

    pub fn set_title(&mut self, title: impl Into<SharedString>, cx: &mut Context<Self>) {
        let title = title.into();
        if self.title != title {
            self.title = title;
            cx.notify();
        }
    }

    pub fn sidebar_open(&self) -> bool {
        self.sidebar_open
    }

    pub fn sidebar_width(&self) -> Pixels {
        self.sidebar_width
    }

    pub fn right_panel_open(&self) -> bool {
        self.right_panel_open && self.right_panel.is_some()
    }

    pub fn right_panel_width(&self) -> Pixels {
        self.right_panel_width
    }

    pub fn set_sidebar_open(&mut self, open: bool, cx: &mut Context<Self>) {
        if self.sidebar_open != open {
            self.sidebar_open = open;
            cx.notify();
        }
    }

    pub fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        self.set_sidebar_open(!self.sidebar_open, cx);
    }

    pub fn set_right_panel_open(&mut self, open: bool, cx: &mut Context<Self>) {
        if self.right_panel_open != open {
            self.right_panel_open = open;
            cx.notify();
        }
    }

    pub fn toggle_right_panel(&mut self, cx: &mut Context<Self>) {
        self.set_right_panel_open(!self.right_panel_open, cx);
    }

    /// Widths the open side columns get in a window `total` wide: the stored widths, shrunk
    /// (right panel first, never below their minimums) so the main column keeps its minimum.
    /// Stored widths stay, so growing the window back restores them.
    pub fn fitted_widths(&self, total: Pixels) -> (Pixels, Pixels) {
        let zero = px(0.);
        let mut sidebar = if self.sidebar_open {
            self.sidebar_width
        } else {
            zero
        };
        let mut right = if self.right_panel_open() {
            self.right_panel_width
        } else {
            zero
        };
        let mut excess = sidebar + right + MAIN_MIN_WIDTH - total;
        if excess > zero && right > zero {
            let cut = excess.min(right - RIGHT_PANEL_MIN_WIDTH).max(zero);
            right -= cut;
            excess -= cut;
        }
        if excess > zero && sidebar > zero {
            sidebar -= excess.min(sidebar - SIDEBAR_MIN_WIDTH).max(zero);
        }
        (sidebar, right)
    }

    /// Widest the sidebar (or right panel) may grow while the main column keeps its minimum.
    fn room_for(&self, total: Pixels, sidebar: bool) -> Pixels {
        let other = match sidebar {
            true if self.right_panel_open() => self.right_panel_width,
            false if self.sidebar_open => self.sidebar_width,
            _ => px(0.),
        };
        total - other - MAIN_MIN_WIDTH
    }

    fn resize_sidebar(&mut self, width: Pixels, total: Pixels, cx: &mut Context<Self>) {
        let max = SIDEBAR_MAX_WIDTH
            .min(self.room_for(total, true))
            .max(SIDEBAR_MIN_WIDTH);
        let width = width.clamp(SIDEBAR_MIN_WIDTH, max).round();
        if width != self.sidebar_width {
            self.sidebar_width = width;
            cx.notify();
        }
    }

    fn resize_right_panel(&mut self, width: Pixels, total: Pixels, cx: &mut Context<Self>) {
        let max = RIGHT_PANEL_MAX_WIDTH
            .min(self.room_for(total, false))
            .max(RIGHT_PANEL_MIN_WIDTH);
        let width = width.clamp(RIGHT_PANEL_MIN_WIDTH, max).round();
        if width != self.right_panel_width {
            self.right_panel_width = width;
            cx.notify();
        }
    }

    fn render_title_bar(&self, sidebar_width: Pixels, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *cx.palette();
        let toggle_sidebar = IconButton::new(
            ids::TOGGLE_SIDEBAR,
            if self.sidebar_open {
                IconName::PanelLeftClose
            } else {
                IconName::PanelLeftOpen
            },
            if self.sidebar_open {
                "Hide sidebar"
            } else {
                "Show sidebar"
            },
        )
        .keys(SIDEBAR_KEYS)
        .on_click(cx.listener(|this, _, _, cx| this.toggle_sidebar(cx)));

        let leading = div()
            .h_full()
            .flex_shrink_0()
            .flex()
            .items_center()
            .pl(TRAFFIC_LIGHT_INSET)
            .pr_2()
            .map(|this| {
                if self.sidebar_open {
                    this.w(sidebar_width)
                        .justify_end()
                        .bg(p.sidebar)
                        .border_r_1()
                        .border_color(p.sidebar_border)
                } else {
                    this.border_b_1().border_color(p.border)
                }
            })
            .child(toggle_sidebar);

        let trailing = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .pl_3()
            .pr_2()
            .border_b_1()
            .border_color(p.border)
            .child(
                div()
                    .id(ids::TITLE)
                    .accessibility_id(ids::TITLE)
                    .role(Role::Heading)
                    .aria_label(self.title.clone())
                    .min_w_0()
                    .truncate()
                    .text_size(TEXT_MD)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.text)
                    .child(self.title.clone())
                    .test_support(),
            )
            .when(self.right_panel.is_some(), |this| {
                let open = self.right_panel_open;
                this.child(
                    IconButton::new(
                        ids::TOGGLE_RIGHT_PANEL,
                        if open {
                            IconName::PanelRightClose
                        } else {
                            IconName::PanelRightOpen
                        },
                        if open {
                            "Hide side panel"
                        } else {
                            "Show side panel"
                        },
                    )
                    .keys(RIGHT_PANEL_KEYS)
                    .selected(open)
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_right_panel(cx))),
                )
            });

        TitleBar::new()
            .h(TITLE_BAR_HEIGHT)
            .pl(px(0.))
            .pr(px(0.))
            .border_b_0()
            .bg(p.canvas)
            .child(
                div()
                    .id(ids::TITLEBAR)
                    .accessibility_id(ids::TITLEBAR)
                    .role(Role::TitleBar)
                    .aria_label(crate::PRODUCT_NAME)
                    .size_full()
                    .flex()
                    .flex_row()
                    .child(leading)
                    .child(trailing)
                    .test_support(),
            )
    }

    fn render_handle(
        &self,
        id: &'static str,
        label: &'static str,
        width: Pixels,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Stateful<gpui_kit::Div> {
        let hover = cx.palette().focus.opacity(0.7);
        div()
            .id(id)
            .accessibility_id(id)
            .role(Role::Splitter)
            .aria_label(label)
            .aria_numeric_value(f64::from(f32::from(width)))
            .absolute()
            .top_0()
            .bottom_0()
            .w(HANDLE_WIDTH)
            .flex()
            .justify_center()
            .cursor_col_resize()
            .group(id)
            .child(
                div()
                    .w(px(2.))
                    .h_full()
                    .group_hover(id, move |style| style.bg(hover)),
            )
    }
}

impl Render for AppLayout {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *cx.palette();
        let right_open = self.right_panel_open();
        let (sidebar_width, right_panel_width) = self.fitted_widths(window.viewport_size().width);
        let half = HANDLE_WIDTH / 2.;

        let mut body = div()
            .relative()
            .flex()
            .flex_row()
            .flex_1()
            .min_h_0()
            .on_drag_move(
                cx.listener(|this, event: &DragMoveEvent<SidebarResize>, _, cx| {
                    let width = event.event.position.x - event.bounds.left();
                    this.resize_sidebar(width, event.bounds.size.width, cx);
                }),
            )
            .on_drag_move(
                cx.listener(|this, event: &DragMoveEvent<RightPanelResize>, _, cx| {
                    let width = event.bounds.right() - event.event.position.x;
                    this.resize_right_panel(width, event.bounds.size.width, cx);
                }),
            );

        if self.sidebar_open {
            body = body.child(
                div()
                    .id(ids::SIDEBAR)
                    .accessibility_id(ids::SIDEBAR)
                    .role(Role::Navigation)
                    .aria_label("Sidebar")
                    .w(sidebar_width)
                    .h_full()
                    .flex_shrink_0()
                    .overflow_hidden()
                    .bg(p.sidebar)
                    .text_color(p.sidebar_foreground)
                    .border_r_1()
                    .border_color(p.sidebar_border)
                    .child(self.sidebar.clone())
                    .test_support(),
            );
        }

        body = body.child(
            div()
                .id(ids::MAIN)
                .accessibility_id(ids::MAIN)
                .role(Role::Main)
                .aria_label("Main")
                .flex_1()
                .min_w_0()
                .h_full()
                .overflow_hidden()
                .bg(p.canvas)
                .child(self.main.clone())
                .test_support(),
        );

        if let (true, Some(panel)) = (right_open, self.right_panel.as_ref()) {
            body = body.child(
                div()
                    .id(ids::RIGHT_PANEL)
                    .accessibility_id(ids::RIGHT_PANEL)
                    .role(Role::Complementary)
                    .aria_label("Side panel")
                    .w(right_panel_width)
                    .h_full()
                    .flex_shrink_0()
                    .overflow_hidden()
                    .bg(p.canvas)
                    .border_l_1()
                    .border_color(p.border)
                    .child(panel.clone())
                    .test_support(),
            );
        }

        // Handles go last so they paint, and hit-test, above the columns they straddle.
        if self.sidebar_open {
            body = body.child(
                self.render_handle(ids::SIDEBAR_RESIZE, "Resize sidebar", sidebar_width, cx)
                    .left(sidebar_width - half)
                    .on_drag(SidebarResize, |_, _, _, cx| cx.new(|_| ResizeGhost))
                    .test_support(),
            );
        }
        if right_open {
            body = body.child(
                self.render_handle(
                    ids::RIGHT_PANEL_RESIZE,
                    "Resize side panel",
                    right_panel_width,
                    cx,
                )
                .right(right_panel_width - half)
                .on_drag(RightPanelResize, |_, _, _, cx| cx.new(|_| ResizeGhost))
                .test_support(),
            );
        }

        div()
            .id(ids::ROOT)
            .accessibility_id(ids::ROOT)
            .role(Role::Group)
            .aria_label(crate::PRODUCT_NAME)
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(|this, _: &ToggleSidebar, _, cx| this.toggle_sidebar(cx)))
            .on_action(cx.listener(|this, _: &ToggleRightPanel, _, cx| this.toggle_right_panel(cx)))
            .size_full()
            .flex()
            .flex_col()
            .bg(p.canvas)
            .text_color(p.text)
            .child(self.render_title_bar(sidebar_width, cx))
            .child(body)
            .when_some(self.status.clone(), |this, status| {
                this.child(
                    div()
                        .id(ids::STATUS)
                        .accessibility_id(ids::STATUS)
                        .role(Role::Status)
                        .aria_label("Status")
                        .h(STATUS_BAR_HEIGHT)
                        .flex_shrink_0()
                        .border_t_1()
                        .border_color(p.border)
                        .bg(p.canvas)
                        .child(status)
                        .test_support(),
                )
            })
            .test_support()
    }
}
