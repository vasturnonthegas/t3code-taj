//! Table tests for the libghostty-vt engine with recorded VT sequences.

use t3_terminal::keys::{KeyInput, key_input};
use t3_terminal::vt::{CursorStyle, DARK_PALETTE, Rgb, Theme, Vt};

fn vt(cols: u16, rows: u16) -> Vt {
    Vt::new(cols, rows, &Theme::dark()).expect("libghostty-vt loads")
}

fn lines(vt: &mut Vt) -> Vec<String> {
    vt.screen()
        .unwrap()
        .lines
        .iter()
        .map(|row| row.text())
        .collect()
}

#[test]
fn embedded_wasm_matches_the_pinned_revision() {
    let pinned = include_str!("../../../../../native/libghostty-vt/VERSION");
    assert_eq!(t3_terminal::vt::build_revision().unwrap(), pinned.trim());
}

#[test]
fn plain_text_wraps_and_moves_the_cursor() {
    let mut vt = vt(10, 4);
    vt.write(b"hello\r\nworld").unwrap();
    let screen = vt.screen().unwrap();
    assert_eq!((screen.cols, screen.rows), (10, 4));
    assert_eq!(lines(&mut vt)[..2], ["hello", "world"]);
    assert_eq!(screen.cursor, Some((5, 1)));
    vt.write(b"\r\n0123456789AB").unwrap();
    let screen = vt.screen().unwrap();
    assert_eq!(screen.lines[2].text(), "0123456789");
    assert!(screen.lines[2].wraps);
    assert_eq!(screen.lines[3].text(), "AB");
}

#[test]
fn sgr_colors_and_attributes() {
    let mut vt = vt(20, 2);
    vt.write(b"\x1b[31mR\x1b[0m\x1b[1;4mB\x1b[0m\x1b[38;2;1;2;3mT\x1b[7mI\x1b[0m")
        .unwrap();
    let screen = vt.screen().unwrap();
    let cells = &screen.lines[0].cells;
    assert_eq!(cells[0].fg, DARK_PALETTE[1]);
    assert!(cells[1].bold && cells[1].underline);
    assert_eq!(cells[1].fg, screen.fg);
    assert_eq!(cells[2].fg, Rgb::new(1, 2, 3));
    // Inverse swaps the cell's colors.
    assert_eq!(cells[3].bg, Rgb::new(1, 2, 3));
    assert_eq!(cells[3].fg, screen.bg);
    assert_eq!(cells[4].bg, screen.bg);
}

#[test]
fn cursor_movement_and_erase() {
    let mut vt = vt(10, 3);
    vt.write(b"abcdef\x1b[3D\x1b[KXY\x1b[2;4Hz\x1b[?25l")
        .unwrap();
    let screen = vt.screen().unwrap();
    assert_eq!(screen.lines[0].text(), "abcXY");
    assert_eq!(screen.lines[1].text(), "   z");
    assert_eq!(screen.cursor, None);
    vt.write(b"\x1b[?25h\x1b[5 q").unwrap();
    let screen = vt.screen().unwrap();
    assert_eq!(screen.cursor, Some((4, 1)));
    assert_eq!(screen.cursor_style, CursorStyle::Bar);
}

#[test]
fn alternate_screen_restores_the_primary_screen() {
    let mut vt = vt(10, 3);
    vt.write(b"$ less\r\n").unwrap();
    assert!(!vt.is_alternate_screen());
    vt.write(b"\x1b[?1049h\x1b[H\x1b[2Jpager").unwrap();
    assert!(vt.is_alternate_screen());
    assert_eq!(lines(&mut vt)[0], "pager");
    vt.write(b"\x1b[?1049l").unwrap();
    assert!(!vt.is_alternate_screen());
    assert_eq!(lines(&mut vt)[0], "$ less");
}

#[test]
fn wide_characters_take_two_cells() {
    let mut vt = vt(10, 2);
    vt.write("a漢b".as_bytes()).unwrap();
    let screen = vt.screen().unwrap();
    let cells = &screen.lines[0].cells;
    assert_eq!(cells[1].text, "漢");
    assert_eq!(cells[1].wide, 1);
    assert_eq!(cells[2].wide, 2);
    assert_eq!(cells[3].text, "b");
    assert_eq!(screen.lines[0].text(), "a漢b");
    assert_eq!(screen.cursor, Some((4, 0)));
}

#[test]
fn scrollback_scrolls_and_reports_position() {
    let mut vt = vt(10, 3);
    for line in 0..10 {
        vt.write(format!("line{line}\r\n").as_bytes()).unwrap();
    }
    let bar = vt.scrollbar().unwrap();
    assert!(bar.at_bottom());
    assert!(bar.total > bar.len);
    vt.scroll(-3).unwrap();
    assert_eq!(lines(&mut vt)[0], "line5");
    assert!(!vt.scrollbar().unwrap().at_bottom());
    vt.scroll_to_bottom().unwrap();
    assert_eq!(lines(&mut vt)[2], "");
    assert!(vt.scrollbar().unwrap().at_bottom());
}

#[test]
fn resize_reflows_the_grid() {
    let mut vt = vt(10, 3);
    vt.write(b"0123456789abc").unwrap();
    vt.resize(20, 4, 8, 16).unwrap();
    let screen = vt.screen().unwrap();
    assert_eq!((screen.cols, screen.rows), (20, 4));
    assert_eq!(screen.lines[0].text(), "0123456789abc");
}

#[test]
fn queries_produce_replies_for_the_pty() {
    let mut vt = vt(10, 3);
    vt.write(b"ab\x1b[6n").unwrap();
    assert_eq!(vt.take_replies(), b"\x1b[1;3R");
    assert!(vt.take_replies().is_empty());
    vt.reset_and_write(b"\x1b[6n").unwrap();
    assert!(vt.take_replies().is_empty());
}

#[test]
fn selection_copies_text() {
    let mut vt = vt(10, 3);
    vt.write(b"hello\r\nworld").unwrap();
    vt.set_selection((1, 0), (2, 1)).unwrap();
    assert_eq!(vt.selection_text().unwrap(), "ello\nwor");
    assert!(vt.screen().unwrap().lines[0].cells[1].selected);
    vt.clear_selection().unwrap();
    assert_eq!(vt.selection_text().unwrap(), "");
}

#[test]
fn paste_is_bracketed_when_the_program_asks() {
    let mut vt = vt(10, 3);
    assert_eq!(vt.encode_paste("ls").unwrap(), b"ls");
    vt.write(b"\x1b[?2004h").unwrap();
    assert_eq!(vt.encode_paste("ls").unwrap(), b"\x1b[200~ls\x1b[201~");
}

fn encode(vt: &mut Vt, stroke: &'static str, key_char: Option<&str>) -> Vec<u8> {
    let mut keystroke = gpui_kit::Keystroke::parse(stroke).unwrap();
    keystroke.key_char = key_char.map(Into::into);
    let input: KeyInput = key_input(&keystroke).unwrap();
    vt.encode_key(&input).unwrap()
}

#[test]
fn key_encoding_follows_terminal_modes() {
    let mut vt = vt(10, 3);
    let cases: &[(&'static str, Option<&str>, &[u8])] = &[
        ("a", Some("a"), b"a"),
        ("shift-a", Some("A"), b"A"),
        ("ctrl-c", None, b"\x03"),
        ("enter", Some("\n"), b"\r"),
        ("backspace", None, b"\x7f"),
        ("tab", Some("\t"), b"\t"),
        ("escape", None, b"\x1b"),
        ("up", None, b"\x1b[A"),
        ("shift-tab", None, b"\x1b[Z"),
        ("alt-b", Some("∫"), "∫".as_bytes()),
        ("ctrl-left", None, b"\x1b[1;5D"),
        ("f1", None, b"\x1bOP"),
        ("pageup", None, b"\x1b[5~"),
        ("space", Some(" "), b" "),
    ];
    for (stroke, key_char, expected) in cases {
        assert_eq!(&encode(&mut vt, stroke, *key_char), expected, "{stroke}");
    }
    vt.write(b"\x1b[?1h").unwrap();
    assert_eq!(encode(&mut vt, "up", None), b"\x1bOA");
}
