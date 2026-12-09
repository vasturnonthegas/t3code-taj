//! Tern building blocks: thin, Tern-styled wrappers over gpui-kit. View crates use these
//! instead of styling raw kit components. Every block takes an id and sets it as both the GPUI
//! element id and the accessibility id, plus a role and a label.

use crate::metrics::{CONTROL_RADIUS, ROW_HEIGHT, TEXT_LG, TEXT_MD, TEXT_SM, TEXT_XS};
use crate::theme::{ActivePalette as _, Palette};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::kbd::Kbd as KitKbd;
use gpui_kit::component::spinner::Spinner as KitSpinner;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Disableable as _, Icon, IconName, Selectable as _, Sizable as _};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, AnyView, App, ClickEvent, FontWeight, Hsla, Keystroke, Role, SharedString, Window,
    div, px,
};
use std::rc::Rc;

type ClickHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// Tooltip builder for `.tooltip(..)` on any stateful element.
pub fn tooltip(text: impl Into<SharedString>) -> impl Fn(&mut Window, &mut App) -> AnyView {
    let text = text.into();
    move |window, cx| Tooltip::new(text.clone()).build(window, cx)
}

/// Tooltip with a shortcut hint, e.g. `tooltip_with_keys("Toggle sidebar", "cmd-b")`.
pub fn tooltip_with_keys(
    text: impl Into<SharedString>,
    keys: &'static str,
) -> impl Fn(&mut Window, &mut App) -> AnyView {
    let text = text.into();
    let stroke = Keystroke::parse(keys).ok();
    move |window, cx| {
        Tooltip::new(text.clone())
            .key_binding(stroke.clone().map(KitKbd::new))
            .build(window, cx)
    }
}

/// Semantic color family shared by badges, status dots and banners.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tone {
    #[default]
    Neutral,
    Info,
    Success,
    Warning,
    Error,
}

struct ToneColors {
    solid: Hsla,
    foreground: Hsla,
    surface: Hsla,
}

impl Tone {
    fn colors(self, p: &Palette) -> ToneColors {
        let (solid, foreground, surface) = match self {
            Self::Neutral => (p.text_muted, p.text_muted, p.muted),
            Self::Info => (p.info, p.info_foreground, p.info_surface),
            Self::Success => (p.success, p.success_foreground, p.success_surface),
            Self::Warning => (p.warning, p.warning_foreground, p.warning_surface),
            Self::Error => (p.error, p.error_foreground, p.error_surface),
        };
        ToneColors {
            solid,
            foreground,
            surface,
        }
    }

    fn icon(self) -> IconName {
        match self {
            Self::Neutral | Self::Info => IconName::Info,
            Self::Success => IconName::CircleCheck,
            Self::Warning => IconName::TriangleAlert,
            Self::Error => IconName::CircleX,
        }
    }
}

/// Square, icon-only quiet button with a tooltip that doubles as its accessible label.
#[derive(IntoElement)]
pub struct IconButton {
    id: SharedString,
    icon: Icon,
    label: SharedString,
    keys: Option<&'static str>,
    selected: Option<bool>,
    disabled: bool,
    on_click: Option<ClickHandler>,
}

impl IconButton {
    pub fn new(
        id: impl Into<SharedString>,
        icon: impl Into<Icon>,
        label: impl Into<SharedString>,
    ) -> Self {
        Self {
            id: id.into(),
            icon: icon.into(),
            label: label.into(),
            keys: None,
            selected: None,
            disabled: false,
            on_click: None,
        }
    }

    /// Show this shortcut in the tooltip (`"cmd-b"`). Display only; bind the key separately.
    pub fn keys(mut self, keys: &'static str) -> Self {
        self.keys = Some(keys);
        self
    }

    /// Make this a toggle button (exposed as such to accessibility) in the given state.
    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = Some(selected);
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for IconButton {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let tooltip_text = match self.keys.and_then(|keys| Keystroke::parse(keys).ok()) {
            Some(stroke) => format!("{} ({})", self.label, KitKbd::format(&stroke)),
            None => self.label.to_string(),
        };
        Button::new(self.id.clone())
            .accessibility_id(self.id)
            .accessibility_label(self.label)
            .icon(self.icon)
            .ghost()
            .small()
            .when_some(self.selected, |button, selected| {
                button.toggled(selected).selected(selected)
            })
            .disabled(self.disabled)
            .tooltip(tooltip_text)
            .when_some(self.on_click, |button, handler| {
                button.on_click(move |event, window, cx| handler(event, window, cx))
            })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ToolbarButtonStyle {
    #[default]
    Ghost,
    Outline,
    Primary,
    Danger,
}

/// Compact labelled button for toolbars, headers and dialogs.
#[derive(IntoElement)]
pub struct ToolbarButton {
    id: SharedString,
    label: SharedString,
    icon: Option<Icon>,
    style: ToolbarButtonStyle,
    selected: Option<bool>,
    disabled: bool,
    loading: bool,
    on_click: Option<ClickHandler>,
}

impl ToolbarButton {
    pub fn new(id: impl Into<SharedString>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            icon: None,
            style: ToolbarButtonStyle::default(),
            selected: None,
            disabled: false,
            loading: false,
            on_click: None,
        }
    }

    pub fn icon(mut self, icon: impl Into<Icon>) -> Self {
        self.icon = Some(icon.into());
        self
    }

    pub fn style(mut self, style: ToolbarButtonStyle) -> Self {
        self.style = style;
        self
    }

    /// Make this a toggle button (exposed as such to accessibility) in the given state.
    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = Some(selected);
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn loading(mut self, loading: bool) -> Self {
        self.loading = loading;
        self
    }

    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for ToolbarButton {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let button = Button::new(self.id.clone())
            .accessibility_id(self.id)
            .label(self.label)
            .small()
            .when_some(self.selected, |button, selected| {
                button.toggled(selected).selected(selected)
            })
            .disabled(self.disabled)
            .loading(self.loading)
            .when_some(self.icon, Button::icon);
        let button = match self.style {
            ToolbarButtonStyle::Ghost => button.ghost(),
            ToolbarButtonStyle::Outline => button.outline(),
            ToolbarButtonStyle::Primary => button.primary(),
            ToolbarButtonStyle::Danger => button.danger(),
        };
        button.when_some(self.on_click, |button, handler| {
            button.on_click(move |event, window, cx| handler(event, window, cx))
        })
    }
}

/// One selectable row in a list (sidebar threads, projects, settings nav).
#[derive(IntoElement)]
pub struct ListRow {
    id: SharedString,
    label: SharedString,
    icon: Option<Icon>,
    detail: Option<SharedString>,
    trailing: Option<AnyElement>,
    active: bool,
    on_click: Option<ClickHandler>,
}

impl ListRow {
    pub fn new(id: impl Into<SharedString>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            icon: None,
            detail: None,
            trailing: None,
            active: false,
            on_click: None,
        }
    }

    pub fn icon(mut self, icon: impl Into<Icon>) -> Self {
        self.icon = Some(icon.into());
        self
    }

    /// Muted secondary text after the label (e.g. a relative time).
    pub fn detail(mut self, detail: impl Into<SharedString>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    /// Right-aligned slot: badge, status dot, kbd hint or a row action.
    pub fn trailing(mut self, trailing: impl IntoElement) -> Self {
        self.trailing = Some(trailing.into_any_element());
        self
    }

    /// The selected row (current thread / route).
    pub fn active(mut self, active: bool) -> Self {
        self.active = active;
        self
    }

    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for ListRow {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let p = *cx.palette();
        let muted = p.sidebar_muted_foreground;
        div()
            .id(self.id.clone())
            .accessibility_id(self.id)
            .role(Role::ListItem)
            .aria_label(self.label.clone())
            .aria_selected(self.active)
            .h(ROW_HEIGHT)
            .w_full()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .px_2()
            .rounded(CONTROL_RADIUS)
            .border_1()
            .border_color(gpui_kit::transparent_black())
            .text_size(TEXT_MD)
            .text_color(p.sidebar_foreground)
            .cursor_pointer()
            .map(|row| {
                if self.active {
                    row.bg(p.sidebar_row_active)
                        .border_color(p.border)
                        .font_weight(FontWeight::MEDIUM)
                } else {
                    row.hover(|style| style.bg(p.sidebar_row_hover))
                }
            })
            .when_some(self.icon, |row, icon| {
                row.child(icon.size(px(15.)).text_color(if self.active {
                    p.sidebar_foreground
                } else {
                    muted
                }))
            })
            .child(div().flex_1().min_w_0().truncate().child(self.label))
            .when_some(self.detail, |row, detail| {
                row.child(
                    div()
                        .flex_shrink_0()
                        .text_size(TEXT_SM)
                        .text_color(muted)
                        .child(detail),
                )
            })
            .when_some(self.trailing, |row, trailing| {
                row.child(div().flex_shrink_0().flex().items_center().child(trailing))
            })
            .when_some(self.on_click, |row, handler| {
                row.on_click(move |event, window, cx| handler(event, window, cx))
            })
            .test_support()
    }
}

/// Small heading above a group of rows, with an optional trailing actions slot.
#[derive(IntoElement)]
pub struct SectionHeader {
    id: SharedString,
    title: SharedString,
    actions: Vec<AnyElement>,
}

impl SectionHeader {
    pub fn new(id: impl Into<SharedString>, title: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            actions: Vec::new(),
        }
    }

    pub fn action(mut self, action: impl IntoElement) -> Self {
        self.actions.push(action.into_any_element());
        self
    }
}

impl RenderOnce for SectionHeader {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let p = cx.palette();
        div()
            .id(self.id.clone())
            .accessibility_id(self.id)
            .role(Role::Heading)
            .aria_label(self.title.clone())
            .h(px(28.))
            .w_full()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .pl_2()
            .pr_1()
            .text_size(TEXT_SM)
            .font_weight(FontWeight::MEDIUM)
            .text_color(p.sidebar_muted_foreground)
            .child(div().truncate().child(self.title))
            .child(div().flex().items_center().gap_0p5().children(self.actions))
            .test_support()
    }
}

/// Centered placeholder for a view with nothing to show yet.
#[derive(IntoElement)]
pub struct EmptyState {
    id: SharedString,
    icon: Icon,
    title: SharedString,
    description: Option<SharedString>,
    actions: Vec<AnyElement>,
}

impl EmptyState {
    pub fn new(
        id: impl Into<SharedString>,
        icon: impl Into<Icon>,
        title: impl Into<SharedString>,
    ) -> Self {
        Self {
            id: id.into(),
            icon: icon.into(),
            title: title.into(),
            description: None,
            actions: Vec::new(),
        }
    }

    pub fn description(mut self, description: impl Into<SharedString>) -> Self {
        self.description = Some(description.into());
        self
    }

    pub fn action(mut self, action: impl IntoElement) -> Self {
        self.actions.push(action.into_any_element());
        self
    }
}

impl RenderOnce for EmptyState {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let p = *cx.palette();
        div()
            .id(self.id.clone())
            .accessibility_id(self.id)
            .role(Role::Group)
            .aria_label(self.title.clone())
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_1()
            .p_6()
            .child(
                div()
                    .size(px(40.))
                    .mb_2()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(10.))
                    .border_1()
                    .border_color(p.border)
                    .bg(p.surface)
                    .child(self.icon.size(px(18.)).text_color(p.text_muted)),
            )
            .child(
                div()
                    .text_size(TEXT_LG)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(p.text)
                    .child(self.title),
            )
            .when_some(self.description, |this, description| {
                this.child(
                    div()
                        .max_w(px(360.))
                        .text_center()
                        .text_size(TEXT_MD)
                        .text_color(p.text_muted)
                        .child(description),
                )
            })
            .when(!self.actions.is_empty(), |this| {
                this.child(
                    div()
                        .mt_3()
                        .flex()
                        .flex_row()
                        .gap_2()
                        .children(self.actions),
                )
            })
            .test_support()
    }
}

/// Small pill with a short label: counts, states, provider names.
#[derive(IntoElement)]
pub struct Badge {
    id: SharedString,
    label: SharedString,
    tone: Tone,
}

impl Badge {
    pub fn new(id: impl Into<SharedString>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            tone: Tone::Neutral,
        }
    }

    pub fn tone(mut self, tone: Tone) -> Self {
        self.tone = tone;
        self
    }
}

impl RenderOnce for Badge {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let colors = self.tone.colors(cx.palette());
        div()
            .id(self.id.clone())
            .accessibility_id(self.id)
            .role(Role::Label)
            .aria_label(self.label.clone())
            .h(px(18.))
            .px(px(7.))
            .flex()
            .items_center()
            .flex_shrink_0()
            .rounded_full()
            .bg(colors.surface)
            .text_color(colors.foreground)
            .text_size(TEXT_XS)
            .font_weight(FontWeight::MEDIUM)
            .child(self.label)
            .test_support()
    }
}

/// 8px status indicator. The label is announced, not drawn.
#[derive(IntoElement)]
pub struct StatusDot {
    id: SharedString,
    tone: Tone,
    label: SharedString,
}

impl StatusDot {
    pub fn new(id: impl Into<SharedString>, tone: Tone, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            tone,
            label: label.into(),
        }
    }
}

impl RenderOnce for StatusDot {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let colors = self.tone.colors(cx.palette());
        div()
            .id(self.id.clone())
            .accessibility_id(self.id)
            .role(Role::Status)
            .aria_label(self.label.clone())
            .tooltip(tooltip(self.label))
            .size(px(8.))
            .flex_shrink_0()
            .rounded_full()
            .bg(colors.solid)
            .test_support()
    }
}

/// Keyboard shortcut hint. `keys` uses GPUI keystroke syntax (`"cmd-shift-p"`); anything that
/// does not parse is shown verbatim.
#[derive(IntoElement)]
pub struct Kbd {
    id: SharedString,
    keys: SharedString,
}

impl Kbd {
    pub fn new(id: impl Into<SharedString>, keys: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            keys: keys.into(),
        }
    }
}

impl RenderOnce for Kbd {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let stroke = Keystroke::parse_with_os(&self.keys, cx.platform_info().os).ok();
        let (kbd, label) = match stroke {
            Some(stroke) => {
                let label = KitKbd::format(&stroke);
                (KitKbd::new(stroke), label)
            }
            None => (KitKbd::label(self.keys.clone()), self.keys.to_string()),
        };
        div()
            .id(self.id.clone())
            .accessibility_id(self.id)
            .role(Role::Label)
            .aria_label(label)
            .flex_shrink_0()
            .child(kbd)
            .test_support()
    }
}

/// Loading indicator. Animates only while rendered; remove it when work finishes.
#[derive(IntoElement)]
pub struct Spinner {
    id: SharedString,
    label: SharedString,
    size: gpui_kit::Pixels,
}

impl Spinner {
    pub fn new(id: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: "Loading".into(),
            size: px(14.),
        }
    }

    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = label.into();
        self
    }

    pub fn size(mut self, size: gpui_kit::Pixels) -> Self {
        self.size = size;
        self
    }
}

impl RenderOnce for Spinner {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let color = cx.palette().text_muted;
        div()
            .id(self.id.clone())
            .accessibility_id(self.id)
            .role(Role::ProgressIndicator)
            .aria_label(self.label)
            .flex_shrink_0()
            .child(
                KitSpinner::new()
                    .icon(IconName::LoaderCircle)
                    .with_size(self.size)
                    .color(color),
            )
            .test_support()
    }
}

/// Inline message strip: connection lost, provider warnings, errors.
#[derive(IntoElement)]
pub struct Banner {
    id: SharedString,
    tone: Tone,
    title: SharedString,
    description: Option<SharedString>,
    actions: Vec<AnyElement>,
    on_dismiss: Option<ClickHandler>,
}

impl Banner {
    pub fn new(id: impl Into<SharedString>, tone: Tone, title: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            tone,
            title: title.into(),
            description: None,
            actions: Vec::new(),
            on_dismiss: None,
        }
    }

    pub fn description(mut self, description: impl Into<SharedString>) -> Self {
        self.description = Some(description.into());
        self
    }

    pub fn action(mut self, action: impl IntoElement) -> Self {
        self.actions.push(action.into_any_element());
        self
    }

    /// Show a close button with id `<banner id>.dismiss`.
    pub fn on_dismiss(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_dismiss = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for Banner {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let p = *cx.palette();
        let colors = self.tone.colors(&p);
        let role = match self.tone {
            Tone::Warning | Tone::Error => Role::Alert,
            _ => Role::Status,
        };
        let dismiss_id = SharedString::from(format!("{}.dismiss", self.id));
        div()
            .id(self.id.clone())
            .accessibility_id(self.id)
            .role(role)
            .aria_label(self.title.clone())
            .w_full()
            .flex()
            .flex_row()
            .items_start()
            .gap_2p5()
            .px_3()
            .py_2p5()
            .rounded(px(10.))
            .border_1()
            .border_color(colors.solid.opacity(0.28))
            .bg(colors.surface)
            .child(
                div().pt(px(1.)).child(
                    Icon::new(self.tone.icon())
                        .size(px(16.))
                        .text_color(colors.solid),
                ),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .child(
                        div()
                            .text_size(TEXT_MD)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(p.text)
                            .child(self.title),
                    )
                    .when_some(self.description, |this, description| {
                        this.child(
                            div()
                                .text_size(TEXT_SM)
                                .text_color(p.text_muted)
                                .child(description),
                        )
                    }),
            )
            .when(!self.actions.is_empty(), |this| {
                this.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .children(self.actions),
                )
            })
            .when_some(self.on_dismiss, |this, handler| {
                this.child(
                    IconButton::new(dismiss_id, IconName::Close, "Dismiss")
                        .on_click(move |event, window, cx| handler(event, window, cx)),
                )
            })
            .test_support()
    }
}

/// Inline bordered box for grouped content (settings groups, summaries).
#[derive(IntoElement)]
pub struct Card {
    id: SharedString,
    title: Option<SharedString>,
    description: Option<SharedString>,
    children: Vec<AnyElement>,
}

impl Card {
    pub fn new(id: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            title: None,
            description: None,
            children: Vec::new(),
        }
    }

    pub fn title(mut self, title: impl Into<SharedString>) -> Self {
        self.title = Some(title.into());
        self
    }

    pub fn description(mut self, description: impl Into<SharedString>) -> Self {
        self.description = Some(description.into());
        self
    }
}

impl ParentElement for Card {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for Card {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let p = *cx.palette();
        let label = self.title.clone().unwrap_or_else(|| self.id.clone());
        div()
            .id(self.id.clone())
            .accessibility_id(self.id)
            .role(Role::Group)
            .aria_label(label)
            .flex()
            .flex_col()
            .gap_3()
            .p_4()
            .rounded(px(12.))
            .border_1()
            .border_color(p.border)
            .bg(p.surface)
            .when(self.title.is_some() || self.description.is_some(), |this| {
                this.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .when_some(self.title, |this, title| {
                            this.child(
                                div()
                                    .text_size(TEXT_MD)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(p.text)
                                    .child(title),
                            )
                        })
                        .when_some(self.description, |this, description| {
                            this.child(
                                div()
                                    .text_size(TEXT_SM)
                                    .text_color(p.text_muted)
                                    .child(description),
                            )
                        }),
                )
            })
            .children(self.children)
            .test_support()
    }
}

/// Full-height surface with a 40px header (title + actions) and a body; used for the right
/// panel and side views.
#[derive(IntoElement)]
pub struct Panel {
    id: SharedString,
    title: SharedString,
    actions: Vec<AnyElement>,
    children: Vec<AnyElement>,
}

impl Panel {
    pub fn new(id: impl Into<SharedString>, title: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            actions: Vec::new(),
            children: Vec::new(),
        }
    }

    pub fn action(mut self, action: impl IntoElement) -> Self {
        self.actions.push(action.into_any_element());
        self
    }
}

impl ParentElement for Panel {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for Panel {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let p = *cx.palette();
        div()
            .id(self.id.clone())
            .accessibility_id(self.id)
            .role(Role::Region)
            .aria_label(self.title.clone())
            .size_full()
            .flex()
            .flex_col()
            .bg(p.canvas)
            .child(
                div()
                    .h(px(40.))
                    .flex_shrink_0()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .pl_3()
                    .pr_1p5()
                    .border_b_1()
                    .border_color(p.border)
                    .child(
                        div()
                            .truncate()
                            .text_size(TEXT_MD)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.text)
                            .child(self.title),
                    )
                    .child(div().flex().items_center().gap_0p5().children(self.actions)),
            )
            .child(div().flex_1().min_h_0().children(self.children))
            .test_support()
    }
}
