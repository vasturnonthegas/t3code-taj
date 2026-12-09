//! T1 tests for the diff panel: simulated platform, no server.

use std::time::Instant;

use gpui_kit::test::TestWindowExt;
use gpui_kit::{AnyWindowHandle, AppContext as _, Entity, TestAppContext, base::Root, px, size};
use t3_diff::{DiffDocument, DiffPanel, Layout};

fn open(cx: &mut TestAppContext) -> (Entity<DiffPanel>, AnyWindowHandle) {
    cx.update(|cx| {
        t3_ui::init(cx);
        t3_diff::init(cx);
    });
    let state = cx.update(t3_state::new_app_state);
    let mut panel = None;
    let handle = cx.open_window(size(px(720.), px(900.)), |window, cx| {
        let view = cx.new(|cx| DiffPanel::new(state, window, cx));
        panel = Some(view.clone());
        Root::new(view, window, cx)
    });
    (panel.unwrap(), handle.into())
}

fn frame(
    cx: &mut TestAppContext,
    handle: AnyWindowHandle,
    f: impl FnOnce(&mut gpui_kit::Window, &mut gpui_kit::App),
) {
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        f(window, cx);
    })
    .unwrap();
}

fn patch(files: usize, lines: usize, start: usize) -> String {
    let mut out = String::new();
    for f in start..start + files {
        out.push_str(&format!(
            "diff --git a/src/file{f}.rs b/src/file{f}.rs\n--- a/src/file{f}.rs\n+++ b/src/file{f}.rs\n@@ -1,{lines} +1,{lines} @@\n"
        ));
        for l in 0..lines {
            match l % 4 {
                0 => out.push_str(&format!(
                    "-let value_{l} = {l};\n+let value_{l} = {};\n",
                    l + 1
                )),
                _ => out.push_str(&format!(" // context line {l} of file {f}\n")),
            }
        }
    }
    out
}

fn json(cx: &mut TestAppContext, panel: &Entity<DiffPanel>) -> serde_json::Value {
    cx.update(|cx| panel.read(cx).to_json())
}

#[gpui_kit::test]
fn twenty_thousand_lines_render_only_the_viewport(cx: &mut TestAppContext) {
    let (panel, handle) = open(cx);
    let text = patch(200, 100, 0);
    let parsed_at = Instant::now();
    let doc = DiffDocument::parse(&text);
    let parse = parsed_at.elapsed();
    let lines: usize = doc
        .as_ref()
        .unwrap()
        .files()
        .iter()
        .map(|f| f.line_count())
        .sum();
    assert!(lines >= 20_000, "{lines}");
    let started = Instant::now();
    panel.update(cx, |panel, cx| panel.set_document(doc, cx));
    frame(cx, handle, |window, _| {
        assert!(window.try_find("diff.file.0").is_some());
        assert!(window.try_find("diff.file.199").is_none());
    });
    let first = started.elapsed();
    panel.update(cx, |panel, cx| panel.set_layout(Layout::Split, cx));
    frame(cx, handle, |window, _| {
        assert!(window.try_find("diff.file.0").is_some());
        assert!(window.try_find("diff.file.199").is_none());
    });
    // Debug build on the simulated platform; the bound guards against laying out every row.
    eprintln!("20k lines: parse {parse:?}, first frame {first:?}");
    assert!(first.as_millis() < 1_500, "first frame took {first:?}");
    let state = json(cx, &panel);
    assert_eq!(state["fileCount"], 200);
    assert_eq!(state["layout"], "split");
}

#[gpui_kit::test]
fn file_header_click_folds_and_toolbar_toggles(cx: &mut TestAppContext) {
    let (panel, handle) = open(cx);
    let doc = DiffDocument::parse(&patch(3, 8, 0));
    panel.update(cx, |panel, cx| panel.set_document(doc, cx));
    frame(cx, handle, |window, cx| window.click("diff.file.0", cx));
    assert_eq!(json(cx, &panel)["collapsedCount"], 1);
    frame(cx, handle, |window, cx| {
        window.click("diff.collapse-all", cx)
    });
    assert_eq!(json(cx, &panel)["collapsedCount"], 3);
    frame(cx, handle, |window, cx| {
        window.click("diff.collapse-all", cx)
    });
    assert_eq!(json(cx, &panel)["collapsedCount"], 0);
    frame(cx, handle, |window, cx| {
        window.click("diff.layout.split", cx)
    });
    assert_eq!(json(cx, &panel)["layout"], "split");
    frame(cx, handle, |window, cx| window.click("diff.wrap", cx));
    assert_eq!(json(cx, &panel)["wrap"], true);
    frame(cx, handle, |window, _| {
        assert!(window.try_find("diff.files.2").is_some());
    });
}

#[gpui_kit::test]
fn hide_whitespace_recounts(cx: &mut TestAppContext) {
    let (panel, handle) = open(cx);
    let doc = DiffDocument::parse(
        "diff --git a/a.ts b/a.ts\n--- a/a.ts\n+++ b/a.ts\n@@ -1,2 +1,2 @@\n-  if (x) {\n-return 1;\n+if (x) {\n+  return 2;\n",
    );
    panel.update(cx, |panel, cx| panel.set_document(doc, cx));
    // Hidden by default, as the web's `diffIgnoreWhitespace` setting.
    let state = json(cx, &panel);
    assert_eq!(state["hideWhitespace"], true);
    assert_eq!(
        (state["additions"].clone(), state["deletions"].clone()),
        (1.into(), 1.into())
    );
    frame(cx, handle, |window, cx| window.click("diff.whitespace", cx));
    assert_eq!(json(cx, &panel)["additions"], 2);
}

#[gpui_kit::test]
fn new_files_start_folded_when_folding_by_default(cx: &mut TestAppContext) {
    let (panel, handle) = open(cx);
    panel.update(cx, |panel, cx| {
        panel.set_collapse_by_default(true, cx);
        panel.set_document(DiffDocument::parse(&patch(2, 4, 0)), cx);
    });
    assert_eq!(json(cx, &panel)["collapsedCount"], 2);
    frame(cx, handle, |window, cx| window.click("diff.file.1", cx));
    assert_eq!(json(cx, &panel)["collapsedCount"], 1);
    // A refresh brings a third file: it starts folded, the one the user opened stays open.
    panel.update(cx, |panel, cx| {
        panel.set_document(DiffDocument::parse(&patch(3, 4, 0)), cx)
    });
    assert_eq!(json(cx, &panel)["collapsedCount"], 2);
    frame(cx, handle, |window, _| {
        assert!(window.try_find("diff.file.2").is_some());
    });
}

#[gpui_kit::test]
fn unreadable_patch_shows_raw_with_reason(cx: &mut TestAppContext) {
    let (panel, handle) = open(cx);
    panel.update(cx, |panel, cx| {
        panel.set_document(DiffDocument::parse("not a patch\nat all"), cx)
    });
    frame(cx, handle, |window, _| {
        assert!(window.try_find("diff.raw").is_some());
    });
    assert_eq!(
        json(cx, &panel)["raw"],
        "Unsupported diff format. Showing raw patch."
    );
}
