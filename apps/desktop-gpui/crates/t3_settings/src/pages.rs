//! Rendering for the settings shell and its pages. State and actions live in `lib.rs`.

use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::input::Input;
use gpui_kit::component::{IconName, Sizable as _};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, ClickEvent, Context, FontWeight, Role, SharedString, Toggled, Window, div, px,
};
use serde_json::{Value, json};
use t3_state::{ConnectionStatus, Route};
use t3_ui::metrics::{CONTROL_RADIUS, TEXT_LG, TEXT_MD, TEXT_SM, TEXT_XS};
use t3_ui::{
    ActivePalette as _, Badge, Banner, Card, EmptyState, IconButton, ListRow, Palette, Spinner,
    StatusDot, Tone, ToolbarButton, ToolbarButtonStyle,
};

use crate::fields::{self, Control, Field, Page};
use crate::providers::Provider;
use crate::{Load, OrchestratorPhase, SettingsView, appearance};

type Handler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

pub(crate) fn render(
    view: &mut SettingsView,
    _window: &mut Window,
    cx: &mut Context<SettingsView>,
) -> AnyElement {
    let p = *cx.palette();
    let nav = Page::ALL
        .iter()
        .map(|&page| {
            let active = view.query.is_empty() && view.page == page;
            ListRow::new(format!("settings.nav.{}", page.slug()), page.title())
                .icon(page_icon(page))
                .active(active)
                .on_click(cx.listener(move |this, _, window, cx| this.show_page(page, window, cx)))
        })
        .collect::<Vec<_>>();
    let body = if view.query.is_empty() {
        page_body(view, view.page, cx)
    } else {
        search_results(view, cx)
    };
    div()
        .id("settings.root")
        .size_full()
        .flex()
        .flex_row()
        .bg(p.canvas)
        .text_color(p.text)
        .child(
            div()
                .w(px(216.))
                .h_full()
                .flex_shrink_0()
                .flex()
                .flex_col()
                .gap_1()
                .p_3()
                .border_r_1()
                .border_color(p.border)
                .child(
                    Input::new(&view.search)
                        .id("settings.search")
                        .accessibility_id("settings.search")
                        .aria_label("Search settings")
                        .prefix(
                            gpui_kit::component::Icon::new(IconName::Search)
                                .size(px(14.))
                                .text_color(p.text_muted),
                        )
                        .cleanable(true)
                        .small(),
                )
                .child(div().h_2())
                .children(nav),
        )
        .child(
            div()
                .id("settings.content")
                .flex_1()
                .min_w_0()
                .h_full()
                .overflow_y_scroll()
                .child(
                    div()
                        .w_full()
                        .max_w(px(760.))
                        .mx_auto()
                        .flex()
                        .flex_col()
                        .gap_4()
                        .px_8()
                        .py_6()
                        .when_some(view.error.clone(), |this, error| {
                            this.child(
                                Banner::new("settings.error", Tone::Error, "Not saved")
                                    .description(error)
                                    .on_dismiss(cx.listener(|this, _, _, cx| {
                                        this.error = None;
                                        cx.notify();
                                    })),
                            )
                        })
                        .child(body),
                ),
        )
        .into_any_element()
}

fn page_icon(page: Page) -> IconName {
    match page {
        Page::General => IconName::Settings,
        Page::Appearance => IconName::Palette,
        Page::Chat => IconName::Bot,
        Page::Providers => IconName::Building2,
        Page::Orchestrator => IconName::Network,
        Page::About => IconName::Info,
    }
}

fn page_description(page: Page) -> &'static str {
    match page {
        Page::General => "Server behaviour, maintenance and defaults for new threads.",
        Page::Appearance => "How Tern looks on this computer.",
        Page::Chat => "How responses stream and how threads settle.",
        Page::Providers => "Provider instances and the accounts they run on.",
        Page::Orchestrator => "One conversation that can see, start and steer every session.",
        Page::About => "Version and connection details.",
    }
}

fn header(page: Page, p: &Palette) -> impl IntoElement {
    div()
        .id(SharedString::from(format!("settings.page.{}", page.slug())))
        .accessibility_id(SharedString::from(format!("settings.page.{}", page.slug())))
        .role(Role::Heading)
        .aria_label(page.title())
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .text_size(px(20.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(page.title()),
        )
        .child(
            div()
                .text_size(TEXT_MD)
                .text_color(p.text_muted)
                .child(page_description(page)),
        )
        .test_support()
}

fn page_body(view: &SettingsView, page: Page, cx: &mut Context<SettingsView>) -> AnyElement {
    let p = *cx.palette();
    let content = match page {
        Page::General | Page::Chat | Page::Appearance => {
            let fields: Vec<_> = fields::page_fields(page).collect();
            field_sections(view, &fields, false, cx)
        }
        Page::Providers => providers_page(view, cx),
        Page::Orchestrator => orchestrator_page(view, cx),
        Page::About => about_page(view, cx),
    };
    div()
        .flex()
        .flex_col()
        .gap_5()
        .child(header(page, &p))
        .child(content)
        .into_any_element()
}

fn search_results(view: &SettingsView, cx: &mut Context<SettingsView>) -> AnyElement {
    let p = *cx.palette();
    let matches = fields::search(&view.query);
    let title = div()
        .id("settings.results")
        .accessibility_id("settings.results")
        .role(Role::Heading)
        .aria_label("Search results")
        .text_size(px(20.))
        .font_weight(FontWeight::SEMIBOLD)
        .child(format!("Results for \u{201c}{}\u{201d}", view.query))
        .test_support();
    let body = if matches.is_empty() {
        EmptyState::new(
            "settings.results.empty",
            IconName::Search,
            "No settings match",
        )
        .description("Try another word, or pick a page on the left.")
        .into_any_element()
    } else {
        field_sections(view, &matches, true, cx)
    };
    div()
        .flex()
        .flex_col()
        .gap_5()
        .child(title)
        .child(body)
        .when(matches.is_empty(), |this| {
            this.child(
                div().text_size(TEXT_SM).text_color(p.text_muted).child(
                    "Providers and the orchestrator have their own pages and are not searched.",
                ),
            )
        })
        .into_any_element()
}

/// Rows grouped under their section headings, in table order. Server rows wait for settings.
fn field_sections(
    view: &SettingsView,
    list: &[&'static Field],
    with_page: bool,
    cx: &mut Context<SettingsView>,
) -> AnyElement {
    let needs_server = list.iter().any(|f| f.store == fields::Store::Server);
    if needs_server && view.settings.is_none() {
        return loading_state(view, cx);
    }
    let mut groups: Vec<(String, Vec<&'static Field>)> = Vec::new();
    for &field in list {
        let heading = if with_page {
            format!("{} \u{b7} {}", field.page.title(), field.section)
        } else {
            field.section.to_owned()
        };
        match groups.last_mut() {
            Some((last, rows)) if *last == heading => rows.push(field),
            _ => groups.push((heading, vec![field])),
        }
    }
    let p = *cx.palette();
    div()
        .flex()
        .flex_col()
        .gap_5()
        .children(groups.into_iter().map(|(heading, rows)| {
            let count = rows.len();
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .text_size(TEXT_XS)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(p.text_muted)
                        .child(heading.to_uppercase()),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .rounded(px(12.))
                        .border_1()
                        .border_color(p.border)
                        .bg(p.surface)
                        .children(rows.into_iter().enumerate().map(|(index, field)| {
                            field_row(view, field, cx)
                                .when(index + 1 < count, |row| {
                                    row.border_b_1().border_color(p.border)
                                })
                                .into_any_element()
                        })),
                )
        }))
        .into_any_element()
}

fn loading_state(view: &SettingsView, cx: &mut Context<SettingsView>) -> AnyElement {
    let connected = view.state.read(cx).connection == ConnectionStatus::Connected;
    match &view.load {
        Load::Failed(error) if connected => EmptyState::new(
            "settings.load-error",
            IconName::TriangleAlert,
            "Could not load settings",
        )
        .description(error.clone())
        .action(
            ToolbarButton::new("settings.retry", "Retry")
                .style(ToolbarButtonStyle::Outline)
                .on_click(cx.listener(|this, _, _, cx| this.fetch(cx))),
        )
        .into_any_element(),
        _ if !connected => EmptyState::new(
            "settings.offline",
            IconName::CircleX,
            "Not connected to a server",
        )
        .description("Server settings show here once Tern connects.")
        .into_any_element(),
        _ => div()
            .py_8()
            .flex()
            .justify_center()
            .child(Spinner::new("settings.loading").label("Loading settings"))
            .into_any_element(),
    }
}

fn current_value(view: &SettingsView, field: &Field, cx: &App) -> Value {
    if field.key == fields::THEME_KEY {
        return json!(appearance::mode_value(t3_ui::theme_mode(cx)));
    }
    view.settings
        .as_ref()
        .and_then(|s| s.get(field.key))
        .cloned()
        .unwrap_or(Value::Null)
}

fn field_row(
    view: &SettingsView,
    field: &'static Field,
    cx: &mut Context<SettingsView>,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    let p = *cx.palette();
    let value = current_value(view, field, cx);
    let help = match field.control {
        Control::Choice(choices) if field.help.is_empty() => choices
            .iter()
            .find(|c| Some(c.value) == value.as_str())
            .map_or("", |c| c.help),
        _ => field.help,
    };
    let text = div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap_0p5()
        .child(
            div()
                .text_size(TEXT_MD)
                .font_weight(FontWeight::MEDIUM)
                .child(field.label),
        )
        .when(!help.is_empty(), |this| {
            this.child(
                div()
                    .text_size(TEXT_SM)
                    .text_color(p.text_muted)
                    .child(help),
            )
        });
    let id = field.id();
    let row = div()
        .id(SharedString::from(format!("{id}.row")))
        .px_4()
        .py_3()
        .flex()
        .gap_3();
    match field.control {
        Control::Toggle => {
            let on = value.as_bool().unwrap_or(false);
            row.flex_row().items_center().child(text).child(switch(
                id,
                field.label,
                on,
                &p,
                cx.listener(move |this, _, _, cx| this.set_field(field, json!(!on), cx)),
            ))
        }
        Control::Choice(choices) => {
            row.flex_col()
                .child(text)
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .gap_1()
                        .children(choices.iter().map(|choice| {
                            let selected = value.as_str() == Some(choice.value);
                            ToolbarButton::new(format!("{id}.{}", choice.value), choice.label)
                                .style(if selected {
                                    ToolbarButtonStyle::Primary
                                } else {
                                    ToolbarButtonStyle::Outline
                                })
                                .selected(selected)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.set_field(field, json!(choice.value), cx)
                                }))
                        })),
                )
        }
        Control::OptionalNumber { unit, .. } => {
            let number = value.as_i64();
            let step = |delta: i64| {
                cx.listener(move |this: &mut SettingsView, _: &ClickEvent, _, cx| {
                    let current = current_value(this, field, cx);
                    if let Some(next) = fields::step_number(field.control, &current, delta) {
                        this.set_field(field, next, cx);
                    }
                })
            };
            let stepper = number.map(|n| {
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .child(
                        IconButton::new(format!("{id}.dec"), IconName::Minus, "Fewer")
                            .on_click(step(-1)),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("{id}.value")))
                            .accessibility_id(SharedString::from(format!("{id}.value")))
                            .role(Role::Label)
                            .aria_label(format!("{n} {unit}"))
                            .min_w(px(56.))
                            .text_center()
                            .text_size(TEXT_MD)
                            .child(format!("{n} {unit}"))
                            .test_support(),
                    )
                    .child(
                        IconButton::new(format!("{id}.inc"), IconName::Plus, "More")
                            .on_click(step(1)),
                    )
            });
            let on = number.is_some();
            row.flex_row()
                .items_center()
                .child(text)
                .children(stepper)
                .child(switch(
                    id,
                    field.label,
                    on,
                    &p,
                    cx.listener(move |this, _, _, cx| {
                        if let Some(next) = fields::toggle_optional(field.control, !on) {
                            this.set_field(field, next, cx);
                        }
                    }),
                ))
        }
    }
}

/// An on/off switch with a stable id, exposed to accessibility as a switch.
fn switch(
    id: String,
    label: &'static str,
    on: bool,
    p: &Palette,
    handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let handler: Handler = Box::new(handler);
    div()
        .id(SharedString::from(id.clone()))
        .accessibility_id(SharedString::from(id))
        .role(Role::Switch)
        .aria_label(label)
        .aria_toggled(if on { Toggled::True } else { Toggled::False })
        .flex_shrink_0()
        .w(px(34.))
        .h(px(20.))
        .p(px(2.))
        .rounded_full()
        .cursor_pointer()
        .flex()
        .items_center()
        .when(on, |this| this.justify_end())
        .border_1()
        .border_color(if on { p.accent } else { p.border })
        .bg(if on { p.accent } else { p.input })
        .child(
            div()
                .size(px(16.))
                .rounded_full()
                .bg(if on {
                    p.accent_foreground
                } else {
                    p.text_muted
                })
                .shadow_sm(),
        )
        .on_click(move |event, window, cx| {
            cx.stop_propagation();
            handler(event, window, cx);
        })
        .test_support()
}

fn status_tone(provider: &Provider) -> Tone {
    match provider.status.as_str() {
        "ready" => Tone::Success,
        "warning" => Tone::Warning,
        "error" => Tone::Error,
        _ => Tone::Neutral,
    }
}

fn status_label(provider: &Provider) -> &'static str {
    match provider.status.as_str() {
        "ready" => "Ready",
        "warning" => "Needs attention",
        "error" => "Unavailable",
        _ => "Disabled",
    }
}

fn driver_label(driver: &str) -> String {
    match driver {
        "claudeAgent" => "Claude".into(),
        "codex" => "Codex".into(),
        "cursor" => "Cursor".into(),
        "opencode" => "OpenCode".into(),
        "devReplay" => "Replay".into(),
        "antigravity" => "Antigravity".into(),
        "kiro" => "Kiro".into(),
        "muse" => "Muse Code".into(),
        "pi" => "Pi".into(),
        "grok" => "Grok".into(),
        other => other.to_owned(),
    }
}

fn account_line(provider: &Provider) -> String {
    match (provider.account(), provider.auth_status.as_str()) {
        (Some(account), _) => account,
        (None, "unauthenticated") => "Not signed in".into(),
        (None, "authenticated") => "Signed in".into(),
        _ => "Account unknown".into(),
    }
}

fn plural(n: usize, one: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {one}s")
    }
}

fn providers_page(view: &SettingsView, cx: &mut Context<SettingsView>) -> AnyElement {
    let providers = view.providers(cx);
    if providers.is_empty() {
        return EmptyState::new(
            "settings.providers.empty",
            IconName::Building2,
            "No provider instances",
        )
        .description("Provider instances appear here once Tern is connected to a server.")
        .into_any_element();
    }
    if let Some(selected) = &view.selected_provider
        && let Some(provider) = providers.iter().find(|p| &p.instance_id == selected)
    {
        return provider_detail(view, provider, cx);
    }
    let p = *cx.palette();
    let count = providers.len();
    let can_write = view.settings.is_some();
    div()
        .flex()
        .flex_col()
        .gap_3()
        .child(
            div()
                .flex()
                .flex_col()
                .rounded(px(12.))
                .border_1()
                .border_color(p.border)
                .bg(p.surface)
                .children(providers.into_iter().enumerate().map(|(index, provider)| {
                    let id = provider.instance_id.clone();
                    let open_id = id.clone();
                    let enabled = provider.enabled;
                    let toggled = provider.clone();
                    div()
                        .id(SharedString::from(format!("settings.providers.row.{id}")))
                        .accessibility_id(SharedString::from(format!(
                            "settings.providers.row.{id}"
                        )))
                        .role(Role::Button)
                        .aria_label(format!("{} details", provider.display_name))
                        .px_4()
                        .py_3()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_3()
                        .cursor_pointer()
                        .hover(|style| style.bg(p.surface_raised))
                        .when(index + 1 < count, |row| row.border_b_1().border_color(p.border))
                        .child(StatusDot::new(
                            format!("settings.providers.status.{id}"),
                            status_tone(&provider),
                            status_label(&provider),
                        ))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap_0p5()
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap_2()
                                        .child(
                                            div()
                                                .text_size(TEXT_MD)
                                                .font_weight(FontWeight::MEDIUM)
                                                .truncate()
                                                .child(provider.display_name.clone()),
                                        )
                                        .child(Badge::new(
                                            format!("settings.providers.driver.{id}"),
                                            driver_label(&provider.driver),
                                        )),
                                )
                                .child(
                                    div()
                                        .text_size(TEXT_SM)
                                        .text_color(p.text_muted)
                                        .truncate()
                                        .child(format!(
                                            "{} \u{b7} {} \u{b7} {}",
                                            account_line(&provider),
                                            status_label(&provider),
                                            plural(provider.models.len(), "model")
                                        )),
                                ),
                        )
                        .when(can_write, |row| {
                            row.child(switch(
                                format!("settings.providers.enabled.{id}"),
                                "Enabled",
                                enabled,
                                &p,
                                cx.listener(move |this, _, _, cx| {
                                    this.set_provider_enabled(&toggled, !enabled, cx)
                                }),
                            ))
                        })
                        .child(
                            gpui_kit::component::Icon::new(IconName::ChevronRight)
                                .size(px(14.))
                                .text_color(p.text_muted),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.selected_provider = Some(open_id.clone());
                            cx.notify();
                        }))
                        .test_support()
                })),
        )
        .child(
            div()
                .text_size(TEXT_SM)
                .text_color(p.text_muted)
                .child(
                    "Adding instances and interactive sign-in are not in Tern yet; use the web app or the provider's CLI, then the status here updates on its own.",
                ),
        )
        .into_any_element()
}

fn detail_line(label: &'static str, value: String, p: &Palette) -> impl IntoElement {
    div()
        .flex()
        .flex_row()
        .gap_3()
        .text_size(TEXT_MD)
        .child(
            div()
                .w(px(120.))
                .flex_shrink_0()
                .text_color(p.text_muted)
                .child(label),
        )
        .child(div().flex_1().min_w_0().child(value))
}

fn provider_detail(
    view: &SettingsView,
    provider: &Provider,
    cx: &mut Context<SettingsView>,
) -> AnyElement {
    let p = *cx.palette();
    let settings = view.settings.clone().unwrap_or(Value::Null);
    let default = provider.default_model(&settings).map(|m| m.slug.clone());
    let id = provider.instance_id.clone();
    let docs = provider.documentation_url.clone();
    let auth = match provider.auth_status.as_str() {
        "authenticated" => "Signed in",
        "unauthenticated" => "Not signed in",
        _ => "Unknown",
    };
    div()
        .flex()
        .flex_col()
        .gap_4()
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(
                    IconButton::new(
                        "settings.providers.back",
                        IconName::ArrowLeft,
                        "All providers",
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.selected_provider = None;
                        cx.notify();
                    })),
                )
                .child(
                    div()
                        .text_size(TEXT_LG)
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(provider.display_name.clone()),
                )
                .child(StatusDot::new(
                    format!("settings.providers.status.{id}"),
                    status_tone(provider),
                    status_label(provider),
                )),
        )
        .child(
            Card::new("settings.providers.detail")
                .title("Instance")
                .child(detail_line("Instance id", id.clone(), &p))
                .child(detail_line("Driver", driver_label(&provider.driver), &p))
                .child(detail_line("Status", status_label(provider).into(), &p))
                .child(detail_line("Account", account_line(provider), &p))
                .child(detail_line("Sign-in", auth.into(), &p))
                .child(detail_line(
                    "Version",
                    provider.version.clone().unwrap_or_else(|| {
                        if provider.installed {
                            "Unknown".into()
                        } else {
                            "Not installed".into()
                        }
                    }),
                    &p,
                ))
                .child(detail_line(
                    "Enabled",
                    if provider.enabled { "Yes" } else { "No" }.into(),
                    &p,
                ))
                .when_some(provider.message.clone(), |card, message| {
                    card.child(detail_line("Message", message, &p))
                })
                .when_some(docs, |card, url| {
                    card.child(
                        div().flex().flex_row().child(
                            ToolbarButton::new("settings.providers.docs", "Open setup guide")
                                .icon(IconName::ExternalLink)
                                .style(ToolbarButtonStyle::Outline)
                                .on_click(move |_, _, cx| cx.open_url(&url)),
                        ),
                    )
                }),
        )
        .child(
            Card::new("settings.providers.models")
                .title(plural(provider.models.len(), "model"))
                .description("The default model is used for new threads on this instance.")
                .children(provider.models.iter().map(|model| {
                    let is_default = default.as_deref() == Some(model.slug.as_str());
                    div()
                        .id(SharedString::from(format!(
                            "settings.providers.model.{}",
                            model.slug
                        )))
                        .accessibility_id(SharedString::from(format!(
                            "settings.providers.model.{}",
                            model.slug
                        )))
                        .role(Role::ListItem)
                        .aria_label(model.name.clone())
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .text_size(TEXT_MD)
                        .child(div().child(model.name.clone()))
                        .child(
                            div()
                                .flex_1()
                                .text_size(TEXT_SM)
                                .text_color(p.text_muted)
                                .truncate()
                                .child(model.slug.clone()),
                        )
                        .when(is_default, |row| {
                            row.child(
                                Badge::new(
                                    format!("settings.providers.default.{}", model.slug),
                                    "Default",
                                )
                                .tone(Tone::Info),
                            )
                        })
                        .test_support()
                })),
        )
        .into_any_element()
}

fn selection_label(selection: &Value, providers: &[Provider]) -> Option<String> {
    let instance = selection.get("instanceId")?.as_str()?;
    let slug = selection.get("model")?.as_str()?;
    let provider = providers.iter().find(|p| p.instance_id == instance);
    let name = provider.map_or(instance.to_owned(), |p| p.display_name.clone());
    let model = provider
        .and_then(|p| p.models.iter().find(|m| m.slug == slug))
        .map_or(slug.to_owned(), |m| m.name.clone());
    Some(format!("{name} \u{b7} {model}"))
}

fn orchestrator_page(view: &SettingsView, cx: &mut Context<SettingsView>) -> AnyElement {
    if view.settings.is_none() {
        return loading_state(view, cx);
    }
    let p = *cx.palette();
    let providers = view.providers(cx);
    let phase = view.orchestrator_phase();
    let thread_id = view
        .settings
        .as_ref()
        .and_then(|s| fields::get_path(s, &["orchestrator", "threadId"]))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let thread_title = thread_id.as_ref().and_then(|id| {
        view.state
            .read(cx)
            .threads
            .iter()
            .find(|t| &t.id.0 == id)
            .map(|t| t.title.clone())
    });

    let main = match (&phase, &thread_id) {
        (OrchestratorPhase::Exists(_), Some(id)) => Card::new("settings.orchestrator.card")
            .title("Orchestrator")
            .description(match &thread_title {
                Some(title) => format!("Running in \u{201c}{title}\u{201d}."),
                None => format!("Thread {id}. It is not in the thread list yet."),
            })
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap_2()
                    .child(
                        ToolbarButton::new("settings.orchestrator.open", "Open orchestrator")
                            .icon(IconName::ArrowRight)
                            .style(ToolbarButtonStyle::Primary)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.state.update(cx, |state, cx| {
                                    state.navigate(Route::Orchestrator, cx)
                                });
                            })),
                    )
                    .child(
                        ToolbarButton::new("settings.orchestrator.remove", "Remove orchestrator")
                            .style(ToolbarButtonStyle::Outline)
                            .on_click(cx.listener(|this, _, _, cx| this.remove_orchestrator(cx))),
                    ),
            )
            .child(
                div().text_size(TEXT_SM).text_color(p.text_muted).child(
                    "Removing only forgets which thread is the orchestrator; the thread stays.",
                ),
            )
            .into_any_element(),
        _ => create_card(view, &providers, &phase, cx),
    };

    let worker = view
        .settings
        .as_ref()
        .and_then(|s| fields::get_path(s, &["orchestrator", "workerModelSelection"]))
        .filter(|v| !v.is_null())
        .cloned();
    let worker_label = worker
        .as_ref()
        .and_then(|w| selection_label(w, &providers))
        .unwrap_or_else(|| "Not set \u{2014} workers use the default model.".into());
    let picker = if view.worker_picker_open {
        Some(worker_picker(&providers, &worker, cx))
    } else {
        None
    };
    let worker_card = Card::new("settings.orchestrator.worker")
        .title("Worker default model")
        .description("The model new sessions run when the orchestrator does not name one.")
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .id("settings.orchestrator.worker.value")
                        .accessibility_id("settings.orchestrator.worker.value")
                        .role(Role::Label)
                        .aria_label(worker_label.clone())
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(TEXT_MD)
                        .child(worker_label)
                        .test_support(),
                )
                .child(
                    ToolbarButton::new(
                        "settings.orchestrator.worker.choose",
                        if view.worker_picker_open {
                            "Close"
                        } else {
                            "Choose"
                        },
                    )
                    .style(ToolbarButtonStyle::Outline)
                    .selected(view.worker_picker_open)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.worker_picker_open = !this.worker_picker_open;
                        cx.notify();
                    })),
                )
                .child(
                    ToolbarButton::new("settings.orchestrator.worker.clear", "Clear")
                        .style(ToolbarButtonStyle::Ghost)
                        .disabled(worker.is_none())
                        .on_click(
                            cx.listener(|this, _, _, cx| this.set_worker_model(Value::Null, cx)),
                        ),
                ),
        )
        .children(picker);

    div()
        .flex()
        .flex_col()
        .gap_4()
        .child(main)
        .child(worker_card)
        .into_any_element()
}

fn create_card(
    view: &SettingsView,
    providers: &[Provider],
    phase: &OrchestratorPhase,
    cx: &mut Context<SettingsView>,
) -> AnyElement {
    let p = *cx.palette();
    let hosts: Vec<&Provider> = providers
        .iter()
        .filter(|p| p.can_host_orchestrator())
        .collect();
    let selected = view
        .host
        .clone()
        .filter(|id| hosts.iter().any(|h| &h.instance_id == id))
        .or_else(|| {
            hosts
                .iter()
                .find(|h| h.status == "ready")
                .or(hosts.first())
                .map(|h| h.instance_id.clone())
        });
    let creating = *phase == OrchestratorPhase::Creating;
    let host_rows = hosts.iter().map(|host| {
        let id = host.instance_id.clone();
        let pick = id.clone();
        let on = selected.as_deref() == Some(id.as_str());
        let row_id = SharedString::from(format!("settings.orchestrator.host.{id}"));
        div()
            .id(row_id.clone())
            .accessibility_id(row_id)
            .role(Role::RadioButton)
            .aria_label(host.display_name.clone())
            .aria_toggled(if on { Toggled::True } else { Toggled::False })
            .px_3()
            .py_2()
            .flex()
            .flex_row()
            .items_center()
            .gap_3()
            .rounded(CONTROL_RADIUS)
            .border_1()
            .border_color(if on { p.accent } else { p.border })
            .when(on, |row| row.bg(p.accent_surface))
            .cursor_pointer()
            .hover(|style| style.border_color(p.accent))
            .child(
                div()
                    .size(px(14.))
                    .flex_shrink_0()
                    .rounded_full()
                    .border_1()
                    .border_color(if on { p.accent } else { p.text_muted })
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(on, |dot| {
                        dot.child(div().size(px(6.)).rounded_full().bg(p.accent))
                    }),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .text_size(TEXT_MD)
                    .font_weight(FontWeight::MEDIUM)
                    .child(host.display_name.clone()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(TEXT_SM)
                    .text_color(p.text_muted)
                    .child(format!(
                        "{} \u{b7} {}",
                        account_line(host),
                        status_label(host)
                    )),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.host = Some(pick.clone());
                cx.notify();
            }))
            .test_support()
    });
    let modes = crate::fields::RUNTIME_CHOICES.iter().map(|choice| {
        let on = view.runtime_mode == choice.value;
        ToolbarButton::new(
            format!("settings.orchestrator.mode.{}", choice.value),
            choice.label,
        )
        .style(if on {
            ToolbarButtonStyle::Primary
        } else {
            ToolbarButtonStyle::Outline
        })
        .selected(on)
        .on_click(cx.listener(move |this, _, _, cx| {
            this.runtime_mode = choice.value;
            cx.notify();
        }))
    });
    let label = |text: &'static str| {
        div()
            .text_size(TEXT_XS)
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(p.text_muted)
            .child(text.to_uppercase())
    };
    Card::new("settings.orchestrator.card")
        .title("Orchestrator")
        .description(
            "No orchestrator yet. It is one conversation that rolls over by itself and keeps its memory, and it can see, start, steer and summarize sessions in any project.",
        )
        .when_some(
            match phase {
                OrchestratorPhase::Error(error) => Some(error.clone()),
                _ => None,
            },
            |card, error| {
                card.child(
                    Banner::new(
                        "settings.orchestrator.error",
                        Tone::Error,
                        "Could not create the orchestrator",
                    )
                    .description(error)
                    .on_dismiss(cx.listener(|this, _, _, cx| {
                        this.create_error = None;
                        cx.notify();
                    })),
                )
            },
        )
        .child(label("Host"))
        .map(|card| {
            if hosts.is_empty() {
                card.child(
                    div()
                        .text_size(TEXT_SM)
                        .text_color(p.text_muted)
                        .child("Enable a Claude or Codex provider instance to host the orchestrator."),
                )
            } else {
                card.child(div().flex().flex_col().gap_1().children(host_rows))
            }
        })
        .child(label("Permissions"))
        .child(div().flex().flex_row().flex_wrap().gap_1().children(modes))
        .child(
            div()
                .text_size(TEXT_SM)
                .text_color(p.text_muted)
                .child("Full access is preselected: steering Full-access sessions and running worktree setup scripts need it."),
        )
        .child(
            div().flex().flex_row().child(
                ToolbarButton::new(
                    "settings.orchestrator.create",
                    if creating {
                        "Creating orchestrator"
                    } else {
                        "Create orchestrator"
                    },
                )
                .style(ToolbarButtonStyle::Primary)
                .icon(IconName::Plus)
                .loading(creating)
                .disabled(creating || selected.is_none())
                .on_click(cx.listener(move |this, _, _, cx| {
                    if this.host.is_none() {
                        this.host = selected.clone();
                    }
                    this.create_orchestrator(cx)
                })),
            ),
        )
        .into_any_element()
}

fn worker_picker(
    providers: &[Provider],
    current: &Option<Value>,
    cx: &mut Context<SettingsView>,
) -> AnyElement {
    let p = *cx.palette();
    let enabled: Vec<&Provider> = providers
        .iter()
        .filter(|p| p.enabled && !p.models.is_empty())
        .collect();
    div()
        .id("settings.orchestrator.worker.options")
        .accessibility_id("settings.orchestrator.worker.options")
        .role(Role::List)
        .aria_label("Worker models")
        .max_h(px(320.))
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap_1()
        .rounded(CONTROL_RADIUS)
        .border_1()
        .border_color(p.border)
        .p_1()
        .when(enabled.is_empty(), |this| {
            this.child(
                div()
                    .p_2()
                    .text_size(TEXT_SM)
                    .text_color(p.text_muted)
                    .child("No enabled provider offers models."),
            )
        })
        .children(enabled.into_iter().map(|provider| {
            let rows = provider.models.iter().map(|model| {
                let selection = json!({"instanceId": provider.instance_id, "model": model.slug});
                let active = current.as_ref() == Some(&selection);
                ListRow::new(
                    format!(
                        "settings.orchestrator.worker.option.{}.{}",
                        provider.instance_id, model.slug
                    ),
                    model.name.clone(),
                )
                .active(active)
                .when(active, |row| row.icon(IconName::Check))
                .on_click(
                    cx.listener(move |this, _, _, cx| this.set_worker_model(selection.clone(), cx)),
                )
            });
            div()
                .flex()
                .flex_col()
                .child(
                    div()
                        .px_2()
                        .pt_2()
                        .pb_1()
                        .text_size(TEXT_XS)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(p.text_muted)
                        .child(format!(
                            "{} \u{b7} {}",
                            provider.display_name,
                            account_line(provider)
                        )),
                )
                .children(rows)
        }))
        .into_any_element()
}

fn about_page(view: &SettingsView, cx: &mut Context<SettingsView>) -> AnyElement {
    let p = *cx.palette();
    let app = view.state.read(cx);
    let connection = match &app.connection {
        ConnectionStatus::Connected => "Connected".to_owned(),
        ConnectionStatus::Idle => "Not connected".to_owned(),
        ConnectionStatus::StartingServer => "Starting server".to_owned(),
        ConnectionStatus::Connecting => "Connecting".to_owned(),
        ConnectionStatus::Reconnecting { attempt, .. } => format!("Reconnecting ({attempt})"),
        ConnectionStatus::Failed(error) => format!("Failed: {error}"),
    };
    let environment = view
        .config(cx)
        .and_then(|c| c.get("environment").cloned())
        .unwrap_or(Value::Null);
    let text = |key: &str| {
        environment
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or("\u{2014}")
            .to_owned()
    };
    Card::new("settings.about")
        .title(format!(
            "{} {}",
            t3_ui::PRODUCT_NAME,
            env!("CARGO_PKG_VERSION")
        ))
        .description(
            "An unofficial, experimental native desktop client based on the T3 Code source code.",
        )
        .child(detail_line("Connection", connection, &p))
        .child(detail_line("Environment", text("label"), &p))
        .child(detail_line("Server version", text("serverVersion"), &p))
        .child(detail_line(
            "Platform",
            match (
                environment.pointer("/platform/os").and_then(Value::as_str),
                environment
                    .pointer("/platform/arch")
                    .and_then(Value::as_str),
            ) {
                (Some(os), Some(arch)) => format!("{os} ({arch})"),
                _ => "\u{2014}".into(),
            },
            &p,
        ))
        .into_any_element()
}
