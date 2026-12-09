//! App frame: sidebar | main | optional right panel, plus a status line.

use crate::ids;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::prelude::*;
use gpui_kit::{AnyView, Context, IntoElement, ParentElement, Render, Styled, Window, div, px};

pub struct AppLayout {
    pub sidebar: AnyView,
    pub main: AnyView,
    pub right_panel: Option<AnyView>,
    pub status: Option<AnyView>,
}

impl AppLayout {
    pub fn new(sidebar: AnyView, main: AnyView) -> Self {
        Self {
            sidebar,
            main,
            right_panel: None,
            status: None,
        }
    }
}

impl Render for AppLayout {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let body = div()
            .flex()
            .flex_row()
            .flex_1()
            .min_h_0()
            .child(
                div()
                    .id(ids::SIDEBAR)
                    .w(px(260.))
                    .h_full()
                    .border_r_1()
                    .border_color(theme.border)
                    .child(self.sidebar.clone()),
            )
            .child(
                div()
                    .id(ids::MAIN)
                    .flex_1()
                    .h_full()
                    .min_w_0()
                    .child(self.main.clone()),
            )
            .children(self.right_panel.clone().map(|panel| {
                div()
                    .id(ids::RIGHT_PANEL)
                    .w(px(420.))
                    .h_full()
                    .border_l_1()
                    .border_color(theme.border)
                    .child(panel)
            }));
        div()
            .id(ids::ROOT)
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(body)
            .children(self.status.clone())
    }
}
