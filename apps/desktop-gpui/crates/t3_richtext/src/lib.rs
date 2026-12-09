//! Rich text for chat rows: Markdown (CommonMark + GFM tables, task lists, strikethrough) through
//! gpui-base's `TextView`, styled from the Tern palette, with a keyword highlighter for fenced
//! code ([`highlight`]), copy buttons on code blocks, and selection that copies as Markdown.
//!
//! Streaming: a `TextView` keeps its parsed document in element state keyed by its id, and text
//! that extends the previous text re-parses only the last block (`TextViewState::set_text`). So
//! callers hand the full message text every frame under a stable id; the parse stays incremental.
//!
//! Links open with the OS (`App::open_url`); only `http(s)`, `mailto`, `irc(s)` and `xmpp` links
//! stay clickable, as in the web client's allow-list.

pub mod highlight;

use std::ops::Range;
use std::sync::Arc;

use gpui_kit::base::TestSupportExt as _;
use gpui_kit::base::text::{CodeBlock, Link, SelectionFormat, TextView, TextViewStyle};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, ClipboardItem, ElementId, FontStyle, Global, HighlightStyle, Hsla, Role,
    SharedString, div, px, rems, rgb,
};
use t3_ui::{ActivePalette as _, Icon, IconName, Palette, tooltip};

pub use highlight::{Token, is_supported};

type Highlighter = Arc<dyn Fn(&CodeBlock) -> Vec<(Range<usize>, HighlightStyle)> + Send + Sync>;

/// One shared highlighter per appearance, so code blocks keep their cached highlights across
/// frames (a block re-highlights only when handed a different `Arc`).
#[derive(Default)]
struct Highlighters {
    light: Option<Highlighter>,
    dark: Option<Highlighter>,
}

impl Global for Highlighters {}

fn highlighter(is_dark: bool, cx: &mut App) -> Highlighter {
    let slots = cx.default_global::<Highlighters>();
    let slot = if is_dark {
        &mut slots.dark
    } else {
        &mut slots.light
    };
    slot.get_or_insert_with(|| {
        let colors = SyntaxColors::new(is_dark);
        Arc::new(move |block: &CodeBlock| {
            let lang = block.lang().unwrap_or_default();
            highlight::highlight(&lang, &block.code())
                .into_iter()
                .map(|(range, token)| (range, colors.style(token)))
                .collect()
        })
    })
    .clone()
}

#[derive(Clone, Copy)]
struct SyntaxColors {
    keyword: Hsla,
    string: Hsla,
    comment: Hsla,
    number: Hsla,
    ty: Hsla,
    function: Hsla,
    property: Hsla,
    added: Hsla,
    removed: Hsla,
    meta: Hsla,
}

impl SyntaxColors {
    fn new(is_dark: bool) -> Self {
        let c = |value: u32| -> Hsla { rgb(value).into() };
        if is_dark {
            Self {
                keyword: c(0xff7b72),
                string: c(0xa5d6ff),
                comment: c(0x8b949e),
                number: c(0x79c0ff),
                ty: c(0xffa657),
                function: c(0xd2a8ff),
                property: c(0x7ee787),
                added: c(0x3fb950),
                removed: c(0xf85149),
                meta: c(0xd2a8ff),
            }
        } else {
            Self {
                keyword: c(0xcf222e),
                string: c(0x0a3069),
                comment: c(0x6e7781),
                number: c(0x0550ae),
                ty: c(0x953800),
                function: c(0x8250df),
                property: c(0x116329),
                added: c(0x116329),
                removed: c(0x82071e),
                meta: c(0x8250df),
            }
        }
    }

    fn style(&self, token: Token) -> HighlightStyle {
        let color = match token {
            Token::Keyword => self.keyword,
            Token::String => self.string,
            Token::Comment => self.comment,
            Token::Number | Token::Constant => self.number,
            Token::Type => self.ty,
            Token::Function => self.function,
            Token::Property => self.property,
            Token::Added => self.added,
            Token::Removed => self.removed,
            Token::Meta => self.meta,
        };
        HighlightStyle {
            color: Some(color),
            font_style: (token == Token::Comment).then_some(FontStyle::Italic),
            ..HighlightStyle::default()
        }
    }
}

fn style(p: &Palette) -> TextViewStyle {
    TextViewStyle::default()
        .with_dark(p.is_dark)
        .with_foreground(p.text)
        .with_muted_foreground(p.text_muted)
        .with_link(p.info)
        .with_link_hover(p.info)
        .with_selection(p.focus.opacity(0.28))
        .with_code_background(p.code_background)
        .with_inline_code(HighlightStyle {
            background_color: Some(p.code_background),
            ..HighlightStyle::default()
        })
        .with_border(p.border)
        .with_paragraph_gap(rems(0.6))
}

fn allowed_url(url: &str) -> bool {
    let scheme = url
        .split_once(':')
        .map(|(scheme, _)| scheme.to_ascii_lowercase());
    matches!(
        scheme.as_deref(),
        Some("http" | "https" | "mailto" | "irc" | "ircs" | "xmpp")
    )
}

/// A Markdown view of `source`. `id` must stay the same while a message streams so its parse
/// stays incremental.
pub fn markdown(
    id: impl Into<ElementId>,
    source: impl Into<SharedString>,
    cx: &mut App,
) -> TextView {
    let p = *cx.palette();
    TextView::markdown(id, source)
        .style(style(&p))
        .shared_code_block_highlighter(highlighter(p.is_dark, cx))
        .selectable(true)
        .selection_format(SelectionFormat::Source)
        .link(|link: &Link, _: &App| allowed_url(&link.url).then(|| link.clone()))
        .code_block_actions(|block, _, cx| copy_code_button(block, cx))
}

fn copy_code_button(block: &CodeBlock, cx: &mut App) -> AnyElement {
    let p = *cx.palette();
    let start = block.span.map_or(0, |span| span.start);
    let id = SharedString::from(format!("richtext.copy-code-{start}"));
    let code = block.code();
    div()
        .id(id.clone())
        .accessibility_id(id)
        .role(Role::Button)
        .aria_label("Copy code")
        .p_1()
        .rounded(px(5.))
        .cursor_pointer()
        .text_color(p.text_muted)
        .hover(|style| style.bg(p.muted).text_color(p.text))
        .tooltip(tooltip("Copy code"))
        .on_click(move |_, _, cx| {
            let code = code.strip_suffix('\n').unwrap_or(&code).to_owned();
            cx.write_to_clipboard(ClipboardItem::new_string(code));
        })
        .child(Icon::new(IconName::Copy).size(px(13.)))
        .test_support()
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::allowed_url;

    #[test]
    fn link_allow_list() {
        assert!(allowed_url("https://example.com"));
        assert!(allowed_url("MAILTO:a@b.c"));
        assert!(!allowed_url("javascript:alert(1)"));
        assert!(!allowed_url("file:///etc/passwd"));
        assert!(!allowed_url("relative/path.md"));
    }
}
