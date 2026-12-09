//! Text measured the way the wire measures it: JavaScript string offsets are UTF-16 code units,
//! so a delta's `offset` is compared against UTF-16 length, never bytes or `char`s.

/// A string that keeps its UTF-16 length, so appending a delta never rescans the body.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Utf16Text {
    text: String,
    utf16_len: usize,
}

impl Utf16Text {
    pub fn new(text: impl Into<String>) -> Self {
        let text = text.into();
        let utf16_len = utf16_len(&text);
        Self { text, utf16_len }
    }

    pub fn as_str(&self) -> &str {
        &self.text
    }

    pub fn len_utf16(&self) -> usize {
        self.utf16_len
    }

    pub fn push_str(&mut self, chunk: &str) {
        self.text.push_str(chunk);
        self.utf16_len += utf16_len(chunk);
    }

    pub fn into_string(self) -> String {
        self.text
    }
}

impl From<String> for Utf16Text {
    fn from(text: String) -> Self {
        Self::new(text)
    }
}

/// JavaScript `string.length`.
pub fn utf16_len(text: &str) -> usize {
    text.chars().map(char::len_utf16).sum()
}

/// JavaScript `String.prototype.trim` whitespace: Unicode `White_Space` plus the BOM.
pub fn js_trim(text: &str) -> &str {
    text.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
}

/// `text.trim().replace(/\s+/g, " ")`.
pub fn collapse_whitespace(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut pending_space = false;
    for c in js_trim(text).chars() {
        if c.is_whitespace() || c == '\u{feff}' {
            pending_space = true;
            continue;
        }
        if pending_space {
            out.push(' ');
            pending_space = false;
        }
        out.push(c);
    }
    out
}
