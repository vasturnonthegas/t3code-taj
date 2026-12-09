//! libghostty-vt in-process: the same `ghostty-vt.wasm` the web client runs, executed by wasmi.
//!
//! This mirrors the web adapter's ABI use (`apps/web/src/terminal/ghostty/{runtime,core}.ts`);
//! struct layouts come from the module's own `ghostty_type_json`, so only option and data keys
//! are hard-coded here. Upstream pin and MIT notice: `native/libghostty-vt/{VERSION,LICENSE}`.

use std::collections::HashMap;
use std::sync::OnceLock;

use anyhow::{Context as _, Result, anyhow, bail};
use serde::Deserialize;
use wasmi::{Engine, Func, Linker, Memory, Module, Ref, Store, Val, ValType};

static VT_WASM: &[u8] =
    include_bytes!("../../../../web/src/terminal/ghostty/vendor/ghostty-vt.wasm");
static WRITE_PTY_WASM: &[u8] =
    include_bytes!("../../../../web/src/terminal/ghostty/vendor/ghostty-write-pty.wasm");

const SUCCESS: i64 = 0;
const OUT_OF_SPACE: i64 = -3;
const MAX_SCROLLBACK_BYTES: u32 = 10_000_000;
const PALETTE_BYTES: u32 = 256 * 3;
const CODEPOINT_BUFFER_BYTES: u32 = 12;
const SCRATCH_BYTES: u32 = 16;

mod opt {
    pub const USERDATA: u64 = 1;
    pub const WRITE_PTY: u64 = 2;
    pub const COLOR_FOREGROUND: u64 = 12;
    pub const COLOR_BACKGROUND: u64 = 13;
    pub const COLOR_CURSOR: u64 = 14;
    pub const COLOR_PALETTE: u64 = 15;
    pub const SELECTION: u64 = 22;
    pub const DEFAULT_CURSOR_BLINK: u64 = 24;
    pub const SCROLLBACK_MAX_BYTES: u64 = 28;
}

mod data {
    pub const ACTIVE_SCREEN: u64 = 6;
    pub const KITTY_KEYBOARD_FLAGS: u64 = 8;
    pub const SCROLLBAR: u64 = 9;
    pub const COLOR_PALETTE_DEFAULT: u64 = 25;
    pub const SELECTION: u64 = 31;
    pub const MODE: u64 = 37;
}

mod render {
    pub const COLS: u64 = 1;
    pub const ROWS: u64 = 2;
    pub const DIRTY: u64 = 3;
    pub const ROW_ITERATOR: u64 = 4;
    pub const BACKGROUND: u64 = 5;
    pub const FOREGROUND: u64 = 6;
    pub const CURSOR: u64 = 7;
    pub const CURSOR_HAS_VALUE: u64 = 8;
    pub const CURSOR_STYLE: u64 = 10;
    pub const CURSOR_VISIBLE: u64 = 11;
    pub const CURSOR_BLINKING: u64 = 12;
    pub const CURSOR_IN_VIEWPORT: u64 = 14;
    pub const CURSOR_X: u64 = 15;
    pub const CURSOR_Y: u64 = 16;
    pub const STATE_OPT_DIRTY: u64 = 1;
    pub const ROW_OPT_DIRTY: u64 = 1;
    pub const ROW_DIRTY: u64 = 1;
    pub const ROW_RAW: u64 = 2;
    pub const ROW_CELLS: u64 = 3;
    pub const CELL_RAW: u64 = 1;
    pub const CELL_STYLE: u64 = 2;
    pub const CELL_GRAPHEMES_LENGTH: u64 = 3;
    pub const CELL_GRAPHEMES: u64 = 4;
    pub const CELL_BACKGROUND: u64 = 5;
    pub const CELL_FOREGROUND: u64 = 6;
    pub const CELL_SELECTED: u64 = 7;
    pub const RAW_CELL_WIDE: u64 = 3;
    pub const RAW_ROW_WRAP: u64 = 1;
}

/// `row_cells_get_multi` query block. Optional colors must come last: an unset one stops it.
mod query {
    pub const KEYS: u32 = 0;
    pub const VALUES: u32 = 20;
    pub const GRAPHEMES_LENGTH: u32 = 40;
    pub const SELECTED: u32 = 44;
    pub const BACKGROUND: u32 = 48;
    pub const FOREGROUND: u32 = 52;
    pub const WRITTEN: u32 = 56;
    pub const SIZE: u32 = 60;
}

mod style {
    pub const BOLD: u16 = 1 << 0;
    pub const ITALIC: u16 = 1 << 1;
    pub const FAINT: u16 = 1 << 2;
    pub const INVERSE: u16 = 1 << 4;
    pub const INVISIBLE: u16 = 1 << 5;
    pub const STRIKETHROUGH: u16 = 1 << 6;
    pub const UNDERLINE: u16 = 0x7 << 8;
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb {
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    fn blend(self, back: Rgb) -> Rgb {
        let channel = |front: u8, back: u8| ((front as u16 * 155 + back as u16 * 100) / 255) as u8;
        Rgb::new(
            channel(self.r, back.r),
            channel(self.g, back.g),
            channel(self.b, back.b),
        )
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Cell {
    pub text: String,
    /// 1 for a wide glyph, 2 for its spacer tail (`GhosttyCellWide`).
    pub wide: u8,
    pub fg: Rgb,
    pub bg: Rgb,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strikethrough: bool,
    pub selected: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Row {
    pub cells: Vec<Cell>,
    pub wraps: bool,
}

impl Row {
    pub fn text(&self) -> String {
        let text: String = self
            .cells
            .iter()
            .filter(|cell| cell.wide != 2)
            .map(|cell| {
                if cell.text.is_empty() {
                    " "
                } else {
                    &cell.text
                }
            })
            .collect();
        text.trim_end().to_string()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CursorStyle {
    #[default]
    Block,
    Bar,
    Underline,
    BlockHollow,
}

#[derive(Clone, Debug, Default)]
pub struct Screen {
    pub cols: u16,
    pub rows: u16,
    pub fg: Rgb,
    pub bg: Rgb,
    pub cursor_color: Rgb,
    /// Viewport cell of the cursor when it is visible there.
    pub cursor: Option<(u16, u16)>,
    pub cursor_blinking: bool,
    pub cursor_style: CursorStyle,
    pub lines: Vec<Row>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Scrollbar {
    pub total: u64,
    pub offset: u64,
    pub len: u64,
}

impl Scrollbar {
    pub fn at_bottom(&self) -> bool {
        self.offset + self.len >= self.total
    }
}

pub struct Theme {
    pub fg: Rgb,
    pub bg: Rgb,
    pub cursor: Rgb,
    pub palette: [Rgb; 16],
}

#[derive(Deserialize)]
struct Field {
    offset: u32,
    size: u32,
}

#[derive(Deserialize)]
struct Layout {
    size: u32,
    #[serde(default)]
    fields: HashMap<String, Field>,
}

#[derive(Deserialize)]
struct TypeJson {
    types: HashMap<String, Layout>,
}

#[derive(Default)]
struct Host {
    memory: Option<Memory>,
    replies: Vec<u8>,
}

struct Compiled {
    engine: Engine,
    vt: Module,
    write_pty: Module,
}

fn compiled() -> Result<&'static Compiled> {
    static COMPILED: OnceLock<std::result::Result<Compiled, String>> = OnceLock::new();
    COMPILED
        .get_or_init(|| {
            let engine = Engine::default();
            let vt = Module::new(&engine, VT_WASM).map_err(|error| error.to_string())?;
            let write_pty =
                Module::new(&engine, WRITE_PTY_WASM).map_err(|error| error.to_string())?;
            Ok(Compiled {
                engine,
                vt,
                write_pty,
            })
        })
        .as_ref()
        .map_err(|error| anyhow!("libghostty-vt failed to load: {error}"))
}

struct Export {
    func: Func,
    params: Vec<ValType>,
    returns: bool,
}

/// One terminal's VT state, its own wasm instance, and the encoders that read its modes.
pub struct Vt {
    store: Store<Host>,
    memory: Memory,
    exports: HashMap<&'static str, Export>,
    layouts: HashMap<String, Layout>,
    terminal: u32,
    render_state: u32,
    row_iterator_slot: u32,
    row_cells_slot: u32,
    key_encoder: u32,
    key_event: u32,
    scratch: u32,
    codepoints: u32,
    graphemes: u32,
    grapheme_capacity: u32,
    style: u32,
    cell_query: u32,
    lines: Vec<Row>,
    colors: Option<(Rgb, Rgb)>,
}

impl Vt {
    pub fn new(cols: u16, rows: u16, theme: &Theme) -> Result<Self> {
        let compiled = compiled()?;
        let mut store = Store::new(&compiled.engine, Host::default());
        let mut linker = Linker::<Host>::new(&compiled.engine);
        linker.func_wrap(
            "env",
            "log",
            |_: wasmi::Caller<'_, Host>, _: i32, _: i32| {},
        )?;
        let instance = linker.instantiate_and_start(&mut store, &compiled.vt)?;
        let memory = instance
            .get_memory(&store, "memory")
            .context("libghostty-vt exports no memory")?;
        store.data_mut().memory = Some(memory);

        let mut trampoline_linker = Linker::<Host>::new(&compiled.engine);
        trampoline_linker.func_wrap(
            "env",
            "t3_write_pty",
            |mut caller: wasmi::Caller<'_, Host>,
             _terminal: i32,
             _userdata: i32,
             ptr: i32,
             len: i32| {
                let Some(memory) = caller.data().memory else {
                    return;
                };
                let (start, len) = (ptr as u32 as usize, len as u32 as usize);
                let (bytes, host) = memory.data_and_store_mut(&mut caller);
                if let Some(reply) = bytes.get(start..start + len) {
                    host.replies.extend_from_slice(reply);
                }
            },
        )?;
        let trampoline =
            trampoline_linker.instantiate_and_start(&mut store, &compiled.write_pty)?;
        let write_pty = trampoline
            .get_func(&store, "ghostty_write_pty")
            .context("PTY trampoline exports no ghostty_write_pty")?;
        let table = instance
            .get_table(&store, "__indirect_function_table")
            .context("libghostty-vt exports no function table")?;
        let write_pty_index = table.grow(&mut store, 1, Ref::Func(write_pty.into()))?;

        let mut exports = HashMap::new();
        for export in instance.exports(&store) {
            if let Some(func) = export.clone().into_func() {
                let ty = func.ty(&store);
                let name: &'static str = Box::leak(export.name().to_string().into_boxed_str());
                exports.insert(
                    name,
                    Export {
                        func,
                        params: ty.params().to_vec(),
                        returns: !ty.results().is_empty(),
                    },
                );
            }
        }
        let mut vt = Self {
            store,
            memory,
            exports,
            layouts: HashMap::new(),
            terminal: 0,
            render_state: 0,
            row_iterator_slot: 0,
            row_cells_slot: 0,
            key_encoder: 0,
            key_event: 0,
            scratch: 0,
            codepoints: 0,
            graphemes: 0,
            grapheme_capacity: 0,
            style: 0,
            cell_query: 0,
            lines: Vec::new(),
            colors: None,
        };
        let json = vt.call("ghostty_type_json", &[])? as u32;
        let schema: TypeJson = serde_json::from_slice(vt.c_str(json))?;
        vt.layouts = schema.types;
        vt.init(cols, rows, write_pty_index, theme)?;
        Ok(vt)
    }

    fn init(&mut self, cols: u16, rows: u16, write_pty: u64, theme: &Theme) -> Result<()> {
        self.scratch = self.alloc(SCRATCH_BYTES)?;
        self.terminal = self.new_handle(
            "ghostty_terminal_new",
            &[cols.max(1).into(), rows.max(1).into()],
        )?;
        self.write_u32(self.scratch, MAX_SCROLLBACK_BYTES);
        self.set_terminal(opt::SCROLLBACK_MAX_BYTES, self.scratch)?;
        self.apply_default_cursor_blink()?;
        self.call(
            "ghostty_terminal_set",
            &[self.terminal.into(), opt::USERDATA, 1],
        )?;
        self.call(
            "ghostty_terminal_set",
            &[self.terminal.into(), opt::WRITE_PTY, write_pty],
        )?;
        self.render_state = self.new_handle("ghostty_render_state_new", &[])?;
        self.row_iterator_slot = self.alloc_opaque()?;
        self.ok(
            "ghostty_render_state_row_iterator_new",
            &[0, self.row_iterator_slot.into()],
        )?;
        self.row_cells_slot = self.alloc_opaque()?;
        self.ok(
            "ghostty_render_state_row_cells_new",
            &[0, self.row_cells_slot.into()],
        )?;
        self.key_encoder = self.new_handle("ghostty_key_encoder_new", &[])?;
        self.key_event = self.new_handle("ghostty_key_event_new", &[])?;
        self.codepoints = self.alloc(CODEPOINT_BUFFER_BYTES)?;
        self.style = self.alloc(self.layout("GhosttyStyle")?.size)?;
        self.cell_query = self.alloc(query::SIZE)?;
        let fields = [
            (render::CELL_STYLE, self.style),
            (
                render::CELL_GRAPHEMES_LENGTH,
                self.cell_query + query::GRAPHEMES_LENGTH,
            ),
            (render::CELL_SELECTED, self.cell_query + query::SELECTED),
            (render::CELL_BACKGROUND, self.cell_query + query::BACKGROUND),
            (render::CELL_FOREGROUND, self.cell_query + query::FOREGROUND),
        ];
        for (index, (key, pointer)) in fields.into_iter().enumerate() {
            let index = index as u32 * 4;
            self.write_u32(self.cell_query + query::KEYS + index, key as u32);
            self.write_u32(self.cell_query + query::VALUES + index, pointer);
        }
        self.set_theme(theme)?;
        Ok(())
    }

    /// Feeds PTY output. Terminal replies (DA, DSR, ...) collect for [`Vt::take_replies`].
    pub fn write(&mut self, bytes: &[u8]) -> Result<()> {
        if bytes.is_empty() {
            return Ok(());
        }
        let pointer = self.alloc(bytes.len() as u32)?;
        self.bytes_mut(pointer, bytes.len() as u32)
            .copy_from_slice(bytes);
        let result = self.call(
            "ghostty_terminal_vt_write",
            &[self.terminal.into(), pointer.into(), bytes.len() as u64],
        );
        self.free(pointer, bytes.len() as u32)?;
        result.map(drop)
    }

    pub fn take_replies(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.store.data_mut().replies)
    }

    /// Clears everything and replays `bytes` (a server history snapshot) without replying.
    pub fn reset_and_write(&mut self, bytes: &[u8]) -> Result<()> {
        self.call("ghostty_terminal_reset", &[self.terminal.into()])?;
        self.apply_default_cursor_blink()?;
        self.lines.clear();
        self.write(bytes)?;
        self.take_replies();
        Ok(())
    }

    pub fn resize(
        &mut self,
        cols: u16,
        rows: u16,
        cell_width: u32,
        cell_height: u32,
    ) -> Result<()> {
        self.ok(
            "ghostty_terminal_resize",
            &[
                self.terminal.into(),
                cols.max(1).into(),
                rows.max(1).into(),
                cell_width.max(1).into(),
                cell_height.max(1).into(),
            ],
        )
    }

    pub fn set_theme(&mut self, theme: &Theme) -> Result<()> {
        for (option, color) in [
            (opt::COLOR_FOREGROUND, theme.fg),
            (opt::COLOR_BACKGROUND, theme.bg),
            (opt::COLOR_CURSOR, theme.cursor),
        ] {
            self.bytes_mut(self.scratch, 3)
                .copy_from_slice(&[color.r, color.g, color.b]);
            self.set_terminal(option, self.scratch)?;
        }
        let palette = self.alloc(PALETTE_BYTES)?;
        self.call(
            "ghostty_terminal_get",
            &[
                self.terminal.into(),
                data::COLOR_PALETTE_DEFAULT,
                palette.into(),
            ],
        )?;
        for (index, color) in theme.palette.iter().enumerate() {
            let at = palette + index as u32 * 3;
            self.bytes_mut(at, 3)
                .copy_from_slice(&[color.r, color.g, color.b]);
        }
        let result = self.set_terminal(opt::COLOR_PALETTE, palette);
        self.free(palette, PALETTE_BYTES)?;
        result
    }

    /// Scrolls the viewport by `delta` rows (negative is up, into scrollback).
    pub fn scroll(&mut self, delta: i32) -> Result<()> {
        self.scroll_viewport(2, delta)
    }

    pub fn scroll_to_bottom(&mut self) -> Result<()> {
        self.scroll_viewport(1, 0)
    }

    fn scroll_viewport(&mut self, tag: u32, delta: i32) -> Result<()> {
        let layout = self.layout("GhosttyTerminalScrollViewport")?;
        let (size, tag_offset) = (layout.size, field(layout, "tag")?.offset);
        let value_offset = field(layout, "value")?.offset;
        let scroll = self.alloc(size)?;
        self.write_u32(scroll + tag_offset, tag);
        self.write_u32(scroll + value_offset, delta as u32);
        let result = self.call(
            "ghostty_terminal_scroll_viewport",
            &[self.terminal.into(), scroll.into()],
        );
        self.free(scroll, size)?;
        result.map(drop)
    }

    pub fn scrollbar(&mut self) -> Result<Scrollbar> {
        let layout = self.layout("GhosttyTerminalScrollbar")?;
        let size = layout.size;
        let total = field(layout, "total")?.offset;
        let offset = field(layout, "offset")?.offset;
        let len = field(layout, "len")?.offset;
        let pointer = self.alloc(size)?;
        let result = self.call(
            "ghostty_terminal_get",
            &[self.terminal.into(), data::SCROLLBAR, pointer.into()],
        )?;
        let scrollbar = Scrollbar {
            total: self.read_u64(pointer + total),
            offset: self.read_u64(pointer + offset),
            len: self.read_u64(pointer + len),
        };
        self.free(pointer, size)?;
        if result != SUCCESS {
            bail!("ghostty_terminal_get(scrollbar) failed with {result}");
        }
        Ok(scrollbar)
    }

    pub fn mode(&mut self, mode: u16) -> bool {
        let Ok(layout) = self.layout("GhosttyTerminalModeConfig") else {
            return false;
        };
        let (Ok(mode_field), Ok(value_field)) = (field(layout, "mode"), field(layout, "value"))
        else {
            return false;
        };
        let (mode_offset, value_offset) = (mode_field.offset, value_field.offset);
        self.bytes_mut(self.scratch, SCRATCH_BYTES).fill(0);
        self.bytes_mut(self.scratch + mode_offset, 2)
            .copy_from_slice(&mode.to_le_bytes());
        self.call(
            "ghostty_terminal_get",
            &[self.terminal.into(), data::MODE, self.scratch.into()],
        )
        .is_ok_and(|result| result == SUCCESS)
            && self.bytes(self.scratch + value_offset, 1)[0] != 0
    }

    pub fn is_alternate_screen(&mut self) -> bool {
        self.write_u32(self.scratch, 0);
        self.call(
            "ghostty_terminal_get",
            &[
                self.terminal.into(),
                data::ACTIVE_SCREEN,
                self.scratch.into(),
            ],
        )
        .is_ok_and(|result| result == SUCCESS)
            && self.read_u32(self.scratch) == 1
    }

    pub fn is_bracketed_paste(&mut self) -> bool {
        self.mode(2004)
    }

    pub fn is_mouse_tracking(&mut self) -> bool {
        [9, 1000, 1002, 1003]
            .into_iter()
            .any(|mode| self.mode(mode))
    }

    /// Encodes one key press for the PTY, honoring the program's keyboard modes.
    pub fn encode_key(&mut self, key: &crate::keys::KeyInput) -> Result<Vec<u8>> {
        self.call(
            "ghostty_key_encoder_set_from_terminal",
            &[self.key_encoder.into(), self.terminal.into()],
        )?;
        let event = self.key_event.into();
        self.call("ghostty_key_event_set_action", &[event, 1])?;
        self.call("ghostty_key_event_set_key", &[event, key.key.into()])?;
        self.call("ghostty_key_event_set_mods", &[event, key.mods.into()])?;
        self.call(
            "ghostty_key_event_set_consumed_mods",
            &[event, key.consumed_mods.into()],
        )?;
        self.call("ghostty_key_event_set_composing", &[event, 0])?;
        self.call(
            "ghostty_key_event_set_unshifted_codepoint",
            &[event, key.unshifted.into()],
        )?;
        let text = key.text.as_bytes();
        let text_pointer = if text.is_empty() {
            0
        } else {
            let pointer = self.alloc(text.len() as u32)?;
            self.bytes_mut(pointer, text.len() as u32)
                .copy_from_slice(text);
            pointer
        };
        let string = self.alloc(8)?;
        self.write_u32(string, text_pointer);
        self.write_u32(string + 4, text.len() as u32);
        self.call("ghostty_key_event_set_utf8", &[event, string.into()])?;
        let encoder = self.key_encoder.into();
        let encoded = self.encode_output(|vt, output, size, written| {
            vt.call(
                "ghostty_key_encoder_encode",
                &[encoder, event, output.into(), size.into(), written.into()],
            )
        });
        self.free(string, 8)?;
        if text_pointer != 0 {
            self.free(text_pointer, text.len() as u32)?;
        }
        let encoded = encoded?;
        // xterm-256color terminfo names modified F3 CSI 1;m R; Ghostty sends CSI 13;m ~.
        if let Some(modifier) = encoded
            .strip_prefix(b"\x1b[13;")
            .and_then(|rest| rest.strip_suffix(b"~"))
            && self.mode(66)
            && self.kitty_keyboard_flags() == 0
        {
            let mut patched = b"\x1b[1;".to_vec();
            patched.extend_from_slice(modifier);
            patched.push(b'R');
            return Ok(patched);
        }
        Ok(encoded)
    }

    fn kitty_keyboard_flags(&mut self) -> u8 {
        self.bytes_mut(self.scratch, 1)[0] = 0;
        let _ = self.call(
            "ghostty_terminal_get",
            &[
                self.terminal.into(),
                data::KITTY_KEYBOARD_FLAGS,
                self.scratch.into(),
            ],
        );
        self.bytes(self.scratch, 1)[0]
    }

    /// Wraps pasted text for the PTY (bracketed when the program asked for it).
    pub fn encode_paste(&mut self, text: &str) -> Result<Vec<u8>> {
        if text.is_empty() {
            return Ok(Vec::new());
        }
        let input = text.as_bytes();
        let pointer = self.alloc(input.len() as u32)?;
        self.bytes_mut(pointer, input.len() as u32)
            .copy_from_slice(input);
        let bracketed = u64::from(self.is_bracketed_paste());
        let (pointer64, len) = (u64::from(pointer), input.len() as u64);
        let encoded = self.encode_output(|vt, output, size, written| {
            vt.call(
                "ghostty_paste_encode",
                &[
                    pointer64,
                    len,
                    bracketed,
                    output.into(),
                    size.into(),
                    written.into(),
                ],
            )
        });
        self.free(pointer, input.len() as u32)?;
        encoded
    }

    /// Selects viewport cells `start..=end` (col, row); both ends inclusive.
    pub fn set_selection(&mut self, start: (u16, u32), end: (u16, u32)) -> Result<()> {
        let layout = self.layout("GhosttySelection")?;
        let size = layout.size;
        let (start_field, end_field) = (field(layout, "start")?, field(layout, "end")?);
        let (start_offset, end_offset, ref_size) =
            (start_field.offset, end_field.offset, start_field.size);
        let selection = self.alloc(size)?;
        let start_ref = self.grid_ref(start.0, start.1)?;
        let end_ref = self.grid_ref(end.0, end.1)?;
        let start_bytes = self.bytes(start_ref, ref_size).to_vec();
        let end_bytes = self.bytes(end_ref, ref_size).to_vec();
        self.bytes_mut(selection + start_offset, ref_size)
            .copy_from_slice(&start_bytes);
        self.bytes_mut(selection + end_offset, ref_size)
            .copy_from_slice(&end_bytes);
        let result = self.set_terminal(opt::SELECTION, selection);
        let grid_ref_size = self.layout("GhosttyGridRef")?.size;
        self.free(start_ref, grid_ref_size)?;
        self.free(end_ref, grid_ref_size)?;
        self.free(selection, size)?;
        result
    }

    pub fn clear_selection(&mut self) -> Result<()> {
        self.call(
            "ghostty_terminal_set",
            &[self.terminal.into(), opt::SELECTION, 0],
        )
        .map(drop)
    }

    pub fn select_all(&mut self) -> Result<()> {
        let size = self.layout("GhosttySelection")?.size;
        let selection = self.alloc(size)?;
        let result = self.call(
            "ghostty_terminal_select_all",
            &[self.terminal.into(), selection.into()],
        );
        let applied = match result {
            Ok(SUCCESS) => self.set_terminal(opt::SELECTION, selection),
            Ok(other) => Err(anyhow!("ghostty_terminal_select_all failed with {other}")),
            Err(error) => Err(error),
        };
        self.free(selection, size)?;
        applied
    }

    /// The selected text with soft wraps joined, or empty without a selection.
    pub fn selection_text(&mut self) -> Result<String> {
        let size = self.layout("GhosttySelection")?.size;
        let selection = self.alloc(size)?;
        let result = self.selection_text_into(selection);
        self.free(selection, size)?;
        result
    }

    fn selection_text_into(&mut self, selection: u32) -> Result<String> {
        if self.call(
            "ghostty_terminal_get",
            &[self.terminal.into(), data::SELECTION, selection.into()],
        )? != SUCCESS
        {
            return Ok(String::new());
        }
        let formatter =
            self.new_handle("ghostty_formatter_terminal_new", &[self.terminal.into()])?;
        self.call(
            "ghostty_formatter_set",
            &[formatter.into(), 4, selection.into()],
        )?;
        self.bytes_mut(self.scratch, 1)[0] = 1;
        self.call(
            "ghostty_formatter_set",
            &[formatter.into(), 2, self.scratch.into()],
        )?;
        let text = self.encode_output(|vt, output, size, written| {
            vt.call(
                "ghostty_formatter_format_buf",
                &[formatter.into(), output.into(), size.into(), written.into()],
            )
        });
        self.call("ghostty_formatter_free", &[formatter.into()])?;
        Ok(String::from_utf8_lossy(&text?).into_owned())
    }

    /// The visible grid. Only rows Ghostty marked dirty are re-read; the rest are cached.
    pub fn screen(&mut self) -> Result<Screen> {
        self.ok(
            "ghostty_render_state_update",
            &[self.render_state.into(), self.terminal.into()],
        )?;
        let cols = self.render_u16(render::COLS)?;
        let rows = self.render_u16(render::ROWS)?;
        let fg = self
            .render_color(render::FOREGROUND)?
            .unwrap_or(Rgb::new(229, 231, 235));
        let bg = self.render_color(render::BACKGROUND)?.unwrap_or_default();
        // OSC 10/11 recolor every default cell without marking rows dirty.
        let colors_changed = self.colors.is_some_and(|colors| colors != (fg, bg));
        self.colors = Some((fg, bg));
        let mut dirty = if colors_changed {
            2
        } else {
            self.render_u32(render::DIRTY)?
        };
        let cursor_color = if self.render_bool(render::CURSOR_HAS_VALUE)? {
            self.render_color(render::CURSOR)?.unwrap_or(fg)
        } else {
            fg
        };
        let in_viewport = self.render_bool(render::CURSOR_IN_VIEWPORT)?;
        let cursor = if in_viewport && self.render_bool(render::CURSOR_VISIBLE)? {
            Some((
                self.render_u16(render::CURSOR_X)?,
                self.render_u16(render::CURSOR_Y)?,
            ))
        } else {
            None
        };
        let empty = Cell {
            fg,
            bg,
            ..Cell::default()
        };
        if self.lines.len() != rows as usize
            || self
                .lines
                .iter()
                .any(|row| row.cells.len() != cols as usize)
        {
            self.lines = vec![
                Row {
                    cells: vec![empty.clone(); cols as usize],
                    wraps: false,
                };
                rows as usize
            ];
            dirty = 2;
        }
        if dirty != 0 {
            self.read_dirty_rows(dirty == 2, cols, fg, bg)?;
        }
        Ok(Screen {
            cols,
            rows,
            fg,
            bg,
            cursor_color,
            cursor,
            cursor_blinking: self.render_bool(render::CURSOR_BLINKING)?,
            cursor_style: match self.render_u32(render::CURSOR_STYLE)? {
                0 => CursorStyle::Bar,
                2 => CursorStyle::Underline,
                3 => CursorStyle::BlockHollow,
                _ => CursorStyle::Block,
            },
            lines: self.lines.clone(),
        })
    }

    fn read_dirty_rows(&mut self, all: bool, cols: u16, fg: Rgb, bg: Rgb) -> Result<()> {
        self.ok(
            "ghostty_render_state_get",
            &[
                self.render_state.into(),
                render::ROW_ITERATOR,
                self.row_iterator_slot.into(),
            ],
        )?;
        let iterator = u64::from(self.read_u32(self.row_iterator_slot));
        let mut index = 0;
        while index < self.lines.len()
            && self.call("ghostty_render_state_row_iterator_next", &[iterator])? != 0
        {
            if all || self.row_bool(iterator, render::ROW_DIRTY)? {
                self.lines[index] = self.read_row(iterator, cols, fg, bg)?;
                self.bytes_mut(self.scratch, 1)[0] = 0;
                self.call(
                    "ghostty_render_state_row_set",
                    &[iterator, render::ROW_OPT_DIRTY, self.scratch.into()],
                )?;
            }
            index += 1;
        }
        self.write_u32(self.scratch, 0);
        self.call(
            "ghostty_render_state_set",
            &[
                self.render_state.into(),
                render::STATE_OPT_DIRTY,
                self.scratch.into(),
            ],
        )?;
        Ok(())
    }

    fn read_row(&mut self, iterator: u64, cols: u16, fg: Rgb, bg: Rgb) -> Result<Row> {
        self.ok(
            "ghostty_render_state_row_get",
            &[iterator, render::ROW_RAW, self.scratch.into()],
        )?;
        let raw_row = self.read_u64(self.scratch);
        self.bytes_mut(self.scratch + 8, 1)[0] = 0;
        self.ok(
            "ghostty_row_get",
            &[raw_row, render::RAW_ROW_WRAP, (self.scratch + 8).into()],
        )?;
        let wraps = self.bytes(self.scratch + 8, 1)[0] != 0;

        self.ok(
            "ghostty_render_state_row_get",
            &[iterator, render::ROW_CELLS, self.row_cells_slot.into()],
        )?;
        let cells_iterator = u64::from(self.read_u32(self.row_cells_slot));
        let style_layout = self.layout("GhosttyStyle")?;
        let (style_size, flags_offset) = (style_layout.size, field(style_layout, "flags")?.offset);
        let mut cells: Vec<Cell> = Vec::with_capacity(cols as usize);
        while cells.len() < cols as usize
            && self.call("ghostty_render_state_row_cells_next", &[cells_iterator])? != 0
        {
            self.bytes_mut(self.style, style_size).fill(0);
            let result = self.call(
                "ghostty_render_state_row_cells_get_multi",
                &[
                    cells_iterator,
                    5,
                    (self.cell_query + query::KEYS).into(),
                    (self.cell_query + query::VALUES).into(),
                    (self.cell_query + query::WRITTEN).into(),
                ],
            )?;
            let written = self.read_u32(self.cell_query + query::WRITTEN);
            if written < 3 && result != SUCCESS {
                bail!("ghostty_render_state_row_cells_get_multi failed with {result}");
            }
            let grapheme_length = self.read_u32(self.cell_query + query::GRAPHEMES_LENGTH);
            let selected = self.bytes(self.cell_query + query::SELECTED, 1)[0] != 0;
            let mut cell_bg = if written >= 4 {
                self.read_color(self.cell_query + query::BACKGROUND)
            } else {
                bg
            };
            let mut cell_fg = match written {
                5 => self.read_color(self.cell_query + query::FOREGROUND),
                3 => self
                    .cell_color(cells_iterator, render::CELL_FOREGROUND)?
                    .unwrap_or(fg),
                _ => fg,
            };
            let text = if grapheme_length > 0 {
                self.cell_text(cells_iterator, grapheme_length)?
            } else {
                String::new()
            };
            let mut wide = 0;
            let after_text = cells.last().is_some_and(|cell| !cell.text.is_empty());
            if text.is_empty() && (after_text || cells.len() + 1 == cols as usize) {
                self.ok(
                    "ghostty_render_state_row_cells_get",
                    &[cells_iterator, render::CELL_RAW, self.scratch.into()],
                )?;
                let raw_cell = self.read_u64(self.scratch);
                self.write_u32(self.scratch + 8, 0);
                self.ok(
                    "ghostty_cell_get",
                    &[raw_cell, render::RAW_CELL_WIDE, (self.scratch + 8).into()],
                )?;
                wide = self.read_u32(self.scratch + 8) as u8;
            }
            let flags = u16::from_le_bytes(
                self.bytes(self.style + flags_offset, 2)
                    .try_into()
                    .unwrap_or_default(),
            );
            if flags & style::INVERSE != 0 {
                std::mem::swap(&mut cell_fg, &mut cell_bg);
            }
            if flags & style::FAINT != 0 {
                cell_fg = cell_fg.blend(cell_bg);
            }
            if flags & style::INVISIBLE != 0 {
                cell_fg = cell_bg;
            }
            if wide == 2
                && let Some(glyph) = cells.last_mut()
            {
                glyph.wide = 1;
            }
            cells.push(Cell {
                text,
                wide,
                fg: cell_fg,
                bg: cell_bg,
                bold: flags & style::BOLD != 0,
                italic: flags & style::ITALIC != 0,
                underline: flags & style::UNDERLINE != 0,
                strikethrough: flags & style::STRIKETHROUGH != 0,
                selected,
            });
        }
        cells.resize(
            cols as usize,
            Cell {
                fg,
                bg,
                ..Cell::default()
            },
        );
        Ok(Row { cells, wraps })
    }

    fn cell_text(&mut self, cells_iterator: u64, length: u32) -> Result<String> {
        let size = length * 4;
        if size > self.grapheme_capacity {
            let capacity = size.max(self.grapheme_capacity * 2);
            let buffer = self.alloc(capacity)?;
            if self.graphemes != 0 {
                self.free(self.graphemes, self.grapheme_capacity)?;
            }
            self.graphemes = buffer;
            self.grapheme_capacity = capacity;
        }
        self.write_u32(self.codepoints, self.graphemes);
        self.write_u32(self.codepoints + 4, length);
        self.write_u32(self.codepoints + 8, 0);
        if self.call(
            "ghostty_render_state_row_cells_get",
            &[
                cells_iterator,
                render::CELL_GRAPHEMES,
                self.codepoints.into(),
            ],
        )? != SUCCESS
        {
            return Ok(String::new());
        }
        Ok(self
            .bytes(self.graphemes, size)
            .chunks_exact(4)
            .filter_map(|chunk| {
                char::from_u32(u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]))
            })
            .collect())
    }

    fn grid_ref(&mut self, col: u16, row: u32) -> Result<u32> {
        let point_layout = self.layout("GhosttyPoint")?;
        let (point_size, tag_offset) = (point_layout.size, field(point_layout, "tag")?.offset);
        let value_offset = field(point_layout, "value")?.offset;
        let ref_size = self.layout("GhosttyGridRef")?.size;
        let point = self.alloc(point_size)?;
        self.write_u32(point + tag_offset, 1);
        self.bytes_mut(point + value_offset, 2)
            .copy_from_slice(&col.to_le_bytes());
        self.write_u32(point + value_offset + 4, row);
        let grid_ref = self.alloc(ref_size)?;
        let result = self.call(
            "ghostty_terminal_grid_ref",
            &[self.terminal.into(), point.into(), grid_ref.into()],
        );
        self.free(point, point_size)?;
        match result {
            Ok(SUCCESS) => Ok(grid_ref),
            other => {
                self.free(grid_ref, ref_size)?;
                Err(anyhow!("ghostty_terminal_grid_ref failed: {other:?}"))
            }
        }
    }

    fn apply_default_cursor_blink(&mut self) -> Result<()> {
        self.bytes_mut(self.scratch, 1)[0] = 1;
        self.set_terminal(opt::DEFAULT_CURSOR_BLINK, self.scratch)
    }

    fn set_terminal(&mut self, option: u64, pointer: u32) -> Result<()> {
        self.ok(
            "ghostty_terminal_set",
            &[self.terminal.into(), option, pointer.into()],
        )
    }

    fn render_get(&mut self, key: u64) -> Result<i64> {
        self.bytes_mut(self.scratch, 4).fill(0);
        self.call(
            "ghostty_render_state_get",
            &[self.render_state.into(), key, self.scratch.into()],
        )
    }

    fn render_u16(&mut self, key: u64) -> Result<u16> {
        self.render_get(key)?;
        Ok(u16::from_le_bytes([
            self.bytes(self.scratch, 2)[0],
            self.bytes(self.scratch, 2)[1],
        ]))
    }

    fn render_u32(&mut self, key: u64) -> Result<u32> {
        self.render_get(key)?;
        Ok(self.read_u32(self.scratch))
    }

    fn render_bool(&mut self, key: u64) -> Result<bool> {
        self.render_get(key)?;
        Ok(self.bytes(self.scratch, 1)[0] != 0)
    }

    fn render_color(&mut self, key: u64) -> Result<Option<Rgb>> {
        Ok((self.render_get(key)? == SUCCESS).then(|| self.read_color(self.scratch)))
    }

    fn row_bool(&mut self, iterator: u64, key: u64) -> Result<bool> {
        self.bytes_mut(self.scratch, 1)[0] = 0;
        Ok(self.call(
            "ghostty_render_state_row_get",
            &[iterator, key, self.scratch.into()],
        )? == SUCCESS
            && self.bytes(self.scratch, 1)[0] != 0)
    }

    fn cell_color(&mut self, iterator: u64, key: u64) -> Result<Option<Rgb>> {
        self.bytes_mut(self.scratch, 3).fill(0);
        Ok((self.call(
            "ghostty_render_state_row_cells_get",
            &[iterator, key, self.scratch.into()],
        )? == SUCCESS)
            .then(|| self.read_color(self.scratch)))
    }

    /// Runs a size-query-then-fill encoder (`OUT_OF_SPACE` reports the needed length).
    fn encode_output(
        &mut self,
        mut encode: impl FnMut(&mut Self, u32, u32, u32) -> Result<i64>,
    ) -> Result<Vec<u8>> {
        let written = self.alloc(4)?;
        let result = (|| {
            let size_result = encode(self, 0, 0, written)?;
            let size = self.read_u32(written);
            if size_result != OUT_OF_SPACE || size == 0 {
                return Ok(Vec::new());
            }
            let output = self.alloc(size)?;
            let result = encode(self, output, size, written);
            let length = self.read_u32(written).min(size);
            let bytes = self.bytes(output, length).to_vec();
            self.free(output, size)?;
            Ok(if result? == SUCCESS {
                bytes
            } else {
                Vec::new()
            })
        })();
        self.free(written, 4)?;
        result
    }

    fn new_handle(&mut self, constructor: &'static str, args: &[u64]) -> Result<u32> {
        let slot = self.alloc_opaque()?;
        let mut full = vec![0, u64::from(slot)];
        full.extend_from_slice(args);
        let result = self.call(constructor, &full);
        let handle = self.read_u32(slot);
        self.call("ghostty_wasm_free_opaque", &[slot.into()])?;
        match result? {
            SUCCESS => Ok(handle),
            other => bail!("{constructor} failed with {other}"),
        }
    }

    fn ok(&mut self, name: &'static str, args: &[u64]) -> Result<()> {
        match self.call(name, args)? {
            SUCCESS => Ok(()),
            other => bail!("{name} failed with {other}"),
        }
    }

    fn call(&mut self, name: &'static str, args: &[u64]) -> Result<i64> {
        let export = self
            .exports
            .get(name)
            .with_context(|| format!("libghostty-vt export is unavailable: {name}"))?;
        let params: Vec<Val> = export
            .params
            .iter()
            .zip(args)
            .map(|(ty, arg)| match ty {
                ValType::I64 => Val::I64(*arg as i64),
                _ => Val::I32(*arg as u32 as i32),
            })
            .collect();
        if params.len() != export.params.len() {
            bail!("{name} takes {} arguments", export.params.len());
        }
        let mut results = [Val::I32(0)];
        let outputs = if export.returns {
            &mut results[..]
        } else {
            &mut results[..0]
        };
        export
            .func
            .call(&mut self.store, &params, outputs)
            .with_context(|| format!("{name} trapped"))?;
        Ok(match &results[0] {
            Val::I32(value) => i64::from(*value),
            Val::I64(value) => *value,
            _ => 0,
        })
    }

    fn alloc(&mut self, size: u32) -> Result<u32> {
        let pointer = self.call("ghostty_wasm_alloc", &[size.into()])? as u32;
        if pointer == 0 {
            bail!("libghostty-vt failed to allocate {size} bytes");
        }
        self.bytes_mut(pointer, size).fill(0);
        Ok(pointer)
    }

    fn free(&mut self, pointer: u32, size: u32) -> Result<()> {
        if pointer != 0 {
            self.call("ghostty_wasm_free", &[pointer.into(), size.into()])?;
        }
        Ok(())
    }

    fn alloc_opaque(&mut self) -> Result<u32> {
        let pointer = self.call("ghostty_wasm_alloc_opaque", &[])? as u32;
        if pointer == 0 {
            bail!("libghostty-vt failed to allocate an opaque pointer");
        }
        self.write_u32(pointer, 0);
        Ok(pointer)
    }

    fn layout(&self, name: &str) -> Result<&Layout> {
        self.layouts
            .get(name)
            .with_context(|| format!("libghostty-vt type layout is unavailable: {name}"))
    }

    fn c_str(&self, pointer: u32) -> &[u8] {
        let memory = self.memory.data(&self.store);
        let tail = memory.get(pointer as usize..).unwrap_or_default();
        let end = tail
            .iter()
            .position(|byte| *byte == 0)
            .unwrap_or(tail.len());
        &tail[..end]
    }

    fn bytes(&self, pointer: u32, len: u32) -> &[u8] {
        let memory = self.memory.data(&self.store);
        memory
            .get(pointer as usize..(pointer + len) as usize)
            .unwrap_or_default()
    }

    fn bytes_mut(&mut self, pointer: u32, len: u32) -> &mut [u8] {
        let memory = self.memory.data_mut(&mut self.store);
        memory
            .get_mut(pointer as usize..(pointer + len) as usize)
            .unwrap_or_default()
    }

    fn read_u32(&self, pointer: u32) -> u32 {
        self.bytes(pointer, 4)
            .try_into()
            .map(u32::from_le_bytes)
            .unwrap_or_default()
    }

    fn read_u64(&self, pointer: u32) -> u64 {
        self.bytes(pointer, 8)
            .try_into()
            .map(u64::from_le_bytes)
            .unwrap_or_default()
    }

    fn write_u32(&mut self, pointer: u32, value: u32) {
        let slot = self.bytes_mut(pointer, 4);
        if slot.len() == 4 {
            slot.copy_from_slice(&value.to_le_bytes());
        }
    }

    fn read_color(&self, pointer: u32) -> Rgb {
        match self.bytes(pointer, 3) {
            [r, g, b] => Rgb::new(*r, *g, *b),
            _ => Rgb::default(),
        }
    }
}

fn field<'a>(layout: &'a Layout, name: &str) -> Result<&'a Field> {
    layout
        .fields
        .get(name)
        .with_context(|| format!("libghostty-vt field is unavailable: {name}"))
}

/// The build's embedded upstream revision (`native/libghostty-vt/VERSION`).
pub fn build_revision() -> Result<String> {
    let mut vt = Vt::new(2, 2, &Theme::default())?;
    let out = vt.alloc(8)?;
    vt.ok("ghostty_build_info", &[10, out.into()])?;
    let (pointer, len) = (vt.read_u32(out), vt.read_u32(out + 4));
    Ok(String::from_utf8_lossy(vt.bytes(pointer, len)).into_owned())
}

impl Default for Theme {
    fn default() -> Self {
        Self::dark()
    }
}

/// The web drawer's colors (`apps/web/src/components/ThreadTerminalDrawer.tsx`).
impl Theme {
    pub fn dark() -> Self {
        Self {
            fg: Rgb::new(237, 241, 247),
            bg: Rgb::new(14, 18, 24),
            cursor: Rgb::new(180, 203, 255),
            palette: DARK_PALETTE,
        }
    }

    pub fn light() -> Self {
        Self {
            fg: Rgb::new(28, 33, 41),
            bg: Rgb::new(255, 255, 255),
            cursor: Rgb::new(38, 56, 78),
            palette: LIGHT_PALETTE,
        }
    }
}

pub const DARK_PALETTE: [Rgb; 16] = [
    Rgb::new(0x00, 0x00, 0x00),
    Rgb::new(0xcd, 0x31, 0x31),
    Rgb::new(0x0d, 0xbc, 0x79),
    Rgb::new(0xe5, 0xe5, 0x10),
    Rgb::new(0x24, 0x72, 0xc8),
    Rgb::new(0xbc, 0x3f, 0xbc),
    Rgb::new(0x11, 0xa8, 0xcd),
    Rgb::new(0xe5, 0xe5, 0xe5),
    Rgb::new(0x66, 0x66, 0x66),
    Rgb::new(0xf1, 0x4c, 0x4c),
    Rgb::new(0x23, 0xd1, 0x8b),
    Rgb::new(0xf5, 0xf5, 0x43),
    Rgb::new(0x3b, 0x8e, 0xea),
    Rgb::new(0xd6, 0x70, 0xd6),
    Rgb::new(0x29, 0xb8, 0xdb),
    Rgb::new(0xe5, 0xe5, 0xe5),
];

pub const LIGHT_PALETTE: [Rgb; 16] = [
    Rgb::new(0x00, 0x00, 0x00),
    Rgb::new(0xcd, 0x31, 0x31),
    Rgb::new(0x10, 0x7c, 0x10),
    Rgb::new(0x94, 0x98, 0x00),
    Rgb::new(0x04, 0x51, 0xa5),
    Rgb::new(0xbc, 0x05, 0xbc),
    Rgb::new(0x05, 0x98, 0xbc),
    Rgb::new(0x55, 0x55, 0x55),
    Rgb::new(0x66, 0x66, 0x66),
    Rgb::new(0xcd, 0x31, 0x31),
    Rgb::new(0x14, 0xce, 0x14),
    Rgb::new(0xb5, 0xba, 0x00),
    Rgb::new(0x04, 0x51, 0xa5),
    Rgb::new(0xbc, 0x05, 0xbc),
    Rgb::new(0x05, 0x98, 0xbc),
    Rgb::new(0xa5, 0xa5, 0xa5),
];
