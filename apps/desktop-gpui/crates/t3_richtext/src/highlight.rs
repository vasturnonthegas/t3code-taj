//! A small keyword highlighter for fenced code: comments, strings, numbers, keywords, constants,
//! capitalized types and calls, per language family. No parser, so nesting the lexer cannot see
//! (template literal holes, heredocs, embedded languages) reads as the surrounding token.
//!
//! Highlighted: Rust, TypeScript/JavaScript, Python, Go, Java, Kotlin, Swift, C, C++, C#, shell,
//! JSON, TOML, YAML, CSS, SQL, Ruby, diff. Anything else (HTML, XML, Markdown, Dockerfile, ...)
//! is plain text.

use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Token {
    Keyword,
    String,
    Comment,
    Number,
    Type,
    Constant,
    Function,
    Property,
    Added,
    Removed,
    Meta,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Family {
    CLike,
    Rust,
    Python,
    Shell,
    Json,
    Toml,
    Yaml,
    Css,
    Sql,
    Ruby,
    Diff,
}

struct Grammar {
    family: Family,
    keywords: &'static [&'static str],
    constants: &'static [&'static str],
    line_comments: &'static [&'static str],
    block_comment: Option<(&'static str, &'static str)>,
    quotes: &'static [char],
    capitalized_types: bool,
}

const C_LINE: &[&str] = &["//"];
const C_BLOCK: Option<(&str, &str)> = Some(("/*", "*/"));

const TS_KEYWORDS: &[&str] = &[
    "abstract",
    "as",
    "async",
    "await",
    "break",
    "case",
    "catch",
    "class",
    "const",
    "continue",
    "declare",
    "default",
    "delete",
    "do",
    "else",
    "enum",
    "export",
    "extends",
    "finally",
    "for",
    "from",
    "function",
    "get",
    "if",
    "implements",
    "import",
    "in",
    "instanceof",
    "interface",
    "keyof",
    "let",
    "namespace",
    "new",
    "of",
    "private",
    "protected",
    "public",
    "readonly",
    "return",
    "satisfies",
    "set",
    "static",
    "super",
    "switch",
    "this",
    "throw",
    "try",
    "type",
    "typeof",
    "var",
    "void",
    "while",
    "with",
    "yield",
];
const RUST_KEYWORDS: &[&str] = &[
    "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum", "extern",
    "fn", "for", "if", "impl", "in", "let", "loop", "match", "mod", "move", "mut", "pub", "ref",
    "return", "self", "Self", "static", "struct", "super", "trait", "type", "unsafe", "use",
    "where", "while",
];
const PY_KEYWORDS: &[&str] = &[
    "and", "as", "assert", "async", "await", "break", "class", "continue", "def", "del", "elif",
    "else", "except", "finally", "for", "from", "global", "if", "import", "in", "is", "lambda",
    "match", "case", "nonlocal", "not", "or", "pass", "raise", "return", "try", "while", "with",
    "yield", "self",
];
const GO_KEYWORDS: &[&str] = &[
    "break",
    "case",
    "chan",
    "const",
    "continue",
    "default",
    "defer",
    "else",
    "fallthrough",
    "for",
    "func",
    "go",
    "goto",
    "if",
    "import",
    "interface",
    "map",
    "package",
    "range",
    "return",
    "select",
    "struct",
    "switch",
    "type",
    "var",
];
const JVM_KEYWORDS: &[&str] = &[
    "abstract",
    "actor",
    "as",
    "async",
    "await",
    "break",
    "case",
    "catch",
    "class",
    "companion",
    "const",
    "continue",
    "data",
    "default",
    "do",
    "else",
    "enum",
    "extends",
    "extension",
    "final",
    "finally",
    "for",
    "fun",
    "func",
    "guard",
    "if",
    "implements",
    "import",
    "in",
    "init",
    "interface",
    "internal",
    "is",
    "let",
    "namespace",
    "new",
    "object",
    "open",
    "operator",
    "override",
    "package",
    "private",
    "protected",
    "protocol",
    "public",
    "return",
    "sealed",
    "static",
    "struct",
    "super",
    "suspend",
    "switch",
    "this",
    "throw",
    "throws",
    "try",
    "typealias",
    "using",
    "val",
    "var",
    "void",
    "when",
    "where",
    "while",
];
const C_KEYWORDS: &[&str] = &[
    "auto",
    "break",
    "case",
    "char",
    "class",
    "const",
    "constexpr",
    "continue",
    "default",
    "delete",
    "do",
    "double",
    "else",
    "enum",
    "extern",
    "float",
    "for",
    "goto",
    "if",
    "inline",
    "int",
    "long",
    "namespace",
    "new",
    "private",
    "protected",
    "public",
    "return",
    "short",
    "signed",
    "sizeof",
    "static",
    "struct",
    "switch",
    "template",
    "this",
    "typedef",
    "typename",
    "union",
    "unsigned",
    "using",
    "virtual",
    "void",
    "volatile",
    "while",
    "#include",
    "#define",
    "#ifdef",
    "#ifndef",
    "#endif",
    "#if",
    "#else",
    "#pragma",
];
const SHELL_KEYWORDS: &[&str] = &[
    "if", "then", "else", "elif", "fi", "for", "while", "until", "do", "done", "case", "esac",
    "in", "function", "return", "export", "local", "readonly", "set", "unset", "source", "echo",
    "cd", "exit",
];
const SQL_KEYWORDS: &[&str] = &[
    "select",
    "from",
    "where",
    "and",
    "or",
    "not",
    "insert",
    "into",
    "values",
    "update",
    "set",
    "delete",
    "create",
    "table",
    "index",
    "drop",
    "alter",
    "add",
    "join",
    "left",
    "right",
    "inner",
    "outer",
    "on",
    "group",
    "by",
    "order",
    "having",
    "limit",
    "offset",
    "as",
    "distinct",
    "union",
    "all",
    "primary",
    "key",
    "foreign",
    "references",
    "default",
    "unique",
    "begin",
    "commit",
    "rollback",
    "with",
    "case",
    "when",
    "then",
    "else",
    "end",
    "is",
    "in",
    "like",
];
const RUBY_KEYWORDS: &[&str] = &[
    "alias",
    "and",
    "begin",
    "break",
    "case",
    "class",
    "def",
    "defined?",
    "do",
    "else",
    "elsif",
    "end",
    "ensure",
    "for",
    "if",
    "in",
    "module",
    "next",
    "not",
    "or",
    "redo",
    "rescue",
    "retry",
    "return",
    "self",
    "super",
    "then",
    "undef",
    "unless",
    "until",
    "when",
    "while",
    "yield",
    "require",
    "attr_reader",
    "attr_accessor",
];
const CSS_KEYWORDS: &[&str] = &[
    "@media",
    "@import",
    "@keyframes",
    "@font-face",
    "@supports",
    "@layer",
    "!important",
];

const C_CONSTANTS: &[&str] = &[
    "true",
    "false",
    "null",
    "undefined",
    "nil",
    "None",
    "True",
    "False",
    "NULL",
    "nullptr",
    "NaN",
    "Infinity",
    "iota",
];

fn grammar(lang: &str) -> Option<Grammar> {
    let lang = lang.trim().to_ascii_lowercase();
    let lang = lang
        .split(|c: char| c.is_whitespace() || c == ',' || c == '{')
        .next()
        .unwrap_or_default();
    let c_like = |keywords| Grammar {
        family: Family::CLike,
        keywords,
        constants: C_CONSTANTS,
        line_comments: C_LINE,
        block_comment: C_BLOCK,
        quotes: &['"', '\'', '`'],
        capitalized_types: true,
    };
    let grammar =
        match lang {
            "ts" | "tsx" | "typescript" | "js" | "jsx" | "javascript" | "mjs" | "cjs" | "mts"
            | "cts" => c_like(TS_KEYWORDS),
            "go" | "golang" => c_like(GO_KEYWORDS),
            "java" | "kotlin" | "kt" | "kts" | "swift" | "scala" | "dart" | "cs" | "csharp"
            | "c#" => c_like(JVM_KEYWORDS),
            "c" | "h" | "cpp" | "c++" | "cc" | "cxx" | "hpp" | "hh" | "objc" | "objective-c"
            | "m" => Grammar {
                quotes: &['"', '\''],
                ..c_like(C_KEYWORDS)
            },
            "rust" | "rs" => Grammar {
                family: Family::Rust,
                keywords: RUST_KEYWORDS,
                constants: &["true", "false", "None", "Some", "Ok", "Err"],
                line_comments: C_LINE,
                block_comment: C_BLOCK,
                quotes: &['"'],
                capitalized_types: true,
            },
            "python" | "py" | "python3" | "pyi" => Grammar {
                family: Family::Python,
                keywords: PY_KEYWORDS,
                constants: C_CONSTANTS,
                line_comments: &["#"],
                block_comment: None,
                quotes: &['"', '\''],
                capitalized_types: true,
            },
            "sh" | "bash" | "zsh" | "shell" | "console" | "shellsession" | "fish" => Grammar {
                family: Family::Shell,
                keywords: SHELL_KEYWORDS,
                constants: &["true", "false"],
                line_comments: &["#"],
                block_comment: None,
                quotes: &['"', '\''],
                capitalized_types: false,
            },
            "json" | "jsonc" | "json5" => Grammar {
                family: Family::Json,
                keywords: &[],
                constants: &["true", "false", "null"],
                line_comments: C_LINE,
                block_comment: C_BLOCK,
                quotes: &['"'],
                capitalized_types: false,
            },
            "toml" | "ini" => Grammar {
                family: Family::Toml,
                keywords: &[],
                constants: &["true", "false"],
                line_comments: &["#", ";"],
                block_comment: None,
                quotes: &['"', '\''],
                capitalized_types: false,
            },
            "yaml" | "yml" => Grammar {
                family: Family::Yaml,
                keywords: &[],
                constants: &["true", "false", "null", "yes", "no", "on", "off", "~"],
                line_comments: &["#"],
                block_comment: None,
                quotes: &['"', '\''],
                capitalized_types: false,
            },
            "css" | "scss" | "less" => Grammar {
                family: Family::Css,
                keywords: CSS_KEYWORDS,
                constants: &[],
                line_comments: if lang == "css" { &[] } else { C_LINE },
                block_comment: C_BLOCK,
                quotes: &['"', '\''],
                capitalized_types: false,
            },
            "sql" | "postgres" | "postgresql" | "mysql" | "sqlite" => Grammar {
                family: Family::Sql,
                keywords: SQL_KEYWORDS,
                constants: &["null", "true", "false"],
                line_comments: &["--"],
                block_comment: C_BLOCK,
                quotes: &['\'', '"'],
                capitalized_types: false,
            },
            "ruby" | "rb" => Grammar {
                family: Family::Ruby,
                keywords: RUBY_KEYWORDS,
                constants: &["true", "false", "nil"],
                line_comments: &["#"],
                block_comment: None,
                quotes: &['"', '\''],
                capitalized_types: true,
            },
            "diff" | "patch" => Grammar {
                family: Family::Diff,
                keywords: &[],
                constants: &[],
                line_comments: &[],
                block_comment: None,
                quotes: &[],
                capitalized_types: false,
            },
            _ => return None,
        };
    Some(grammar)
}

/// Whether `lang` (a fence info string) has a grammar here.
pub fn is_supported(lang: &str) -> bool {
    grammar(lang).is_some()
}

/// Token ranges (UTF-8 byte offsets into `code`) for a fenced block in `lang`. Unknown languages
/// return nothing, so the block draws as plain text.
pub fn highlight(lang: &str, code: &str) -> Vec<(Range<usize>, Token)> {
    let Some(grammar) = grammar(lang) else {
        return Vec::new();
    };
    if grammar.family == Family::Diff {
        return diff(code);
    }
    Lexer {
        grammar: &grammar,
        code,
        bytes: code.as_bytes(),
        at: 0,
        line_start: true,
        out: Vec::new(),
    }
    .run()
}

fn diff(code: &str) -> Vec<(Range<usize>, Token)> {
    let mut out = Vec::new();
    let mut start = 0;
    for line in code.split_inclusive('\n') {
        let end = start + line.trim_end_matches('\n').len();
        let token = if line.starts_with("+++") || line.starts_with("---") {
            Some(Token::Meta)
        } else if line.starts_with('+') {
            Some(Token::Added)
        } else if line.starts_with('-') {
            Some(Token::Removed)
        } else if line.starts_with("@@") || line.starts_with("diff ") {
            Some(Token::Meta)
        } else {
            None
        };
        if let Some(token) = token
            && end > start
        {
            out.push((start..end, token));
        }
        start += line.len();
    }
    out
}

struct Lexer<'a> {
    grammar: &'a Grammar,
    code: &'a str,
    bytes: &'a [u8],
    at: usize,
    line_start: bool,
    out: Vec<(Range<usize>, Token)>,
}

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_' || b == b'$' || b == b'@' || b == b'#'
}

fn is_ident(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$' || b == b'?'
}

impl Lexer<'_> {
    fn rest(&self) -> &str {
        &self.code[self.at..]
    }

    fn push(&mut self, range: Range<usize>, token: Token) {
        if !range.is_empty() {
            self.out.push((range, token));
        }
    }

    fn line_end(&self) -> usize {
        self.rest()
            .find('\n')
            .map_or(self.code.len(), |i| self.at + i)
    }

    fn run(mut self) -> Vec<(Range<usize>, Token)> {
        while self.at < self.bytes.len() {
            let b = self.bytes[self.at];
            if b == b'\n' {
                self.at += 1;
                self.line_start = true;
                continue;
            }
            if b == b' ' || b == b'\t' || b == b'\r' {
                self.at += 1;
                continue;
            }
            let at_line_start = std::mem::replace(&mut self.line_start, false);
            if self.comment() || self.string() || self.structured_key(at_line_start) {
                continue;
            }
            if b.is_ascii_digit() {
                self.number();
            } else if is_ident_start(b)
                || (self.grammar.family == Family::Css && matches!(b, b'-' | b'!'))
            {
                self.word();
            } else {
                self.at += self.rest().chars().next().map_or(1, char::len_utf8);
            }
        }
        self.out
    }

    fn comment(&mut self) -> bool {
        let rest = self.rest();
        if let Some((open, close)) = self.grammar.block_comment
            && rest.starts_with(open)
        {
            let end = rest[open.len()..]
                .find(close)
                .map_or(self.code.len(), |i| self.at + open.len() + i + close.len());
            self.push(self.at..end, Token::Comment);
            self.at = end;
            return true;
        }
        let shell_word_start = self.at == 0 || self.bytes[self.at - 1].is_ascii_whitespace();
        let line_comment = self.grammar.line_comments.iter().any(|marker| {
            rest.starts_with(marker)
                && (*marker != "#" || self.grammar.family != Family::Shell || shell_word_start)
        });
        if line_comment && !self.c_preprocessor() {
            let end = self.line_end();
            self.push(self.at..end, Token::Comment);
            self.at = end;
            return true;
        }
        false
    }

    fn c_preprocessor(&self) -> bool {
        self.grammar.keywords.contains(&"#include") && self.bytes[self.at] == b'#'
    }

    fn string(&mut self) -> bool {
        let rest = self.rest();
        let Some(quote) = rest
            .chars()
            .next()
            .filter(|c| self.grammar.quotes.contains(c))
        else {
            return false;
        };
        if self.grammar.family == Family::Rust && quote == '\'' {
            return false;
        }
        if self.grammar.family == Family::Python {
            let triple: String = std::iter::repeat_n(quote, 3).collect();
            if rest.starts_with(&triple) {
                let end = rest[3..]
                    .find(&triple)
                    .map_or(self.code.len(), |i| self.at + 3 + i + 3);
                self.push(self.at..end, Token::String);
                self.at = end;
                return true;
            }
        }
        let multiline = quote == '`';
        let mut end = self.code.len();
        let mut escaped = false;
        for (i, c) in rest.char_indices().skip(1) {
            if escaped {
                escaped = false;
                continue;
            }
            if c == '\\' && self.grammar.family != Family::Sql {
                escaped = true;
            } else if c == quote {
                end = self.at + i + c.len_utf8();
                break;
            } else if c == '\n' && !multiline {
                end = self.at + i;
                break;
            }
        }
        let start = self.at;
        self.at = end;
        let property = matches!(
            self.grammar.family,
            Family::Json | Family::Yaml | Family::Toml
        ) && self.rest().trim_start_matches([' ', '\t']).starts_with(':');
        self.push(
            start..end,
            if property {
                Token::Property
            } else {
                Token::String
            },
        );
        true
    }

    /// TOML/INI tables and keys, YAML keys at the start of a line.
    fn structured_key(&mut self, at_line_start: bool) -> bool {
        if !at_line_start {
            return false;
        }
        let line = &self.code[self.at..self.line_end()];
        match self.grammar.family {
            Family::Toml if line.starts_with('[') => {
                let end = line.find(']').map_or(line.len(), |i| i + 1);
                self.push(self.at..self.at + end, Token::Type);
                self.at += end;
                true
            }
            Family::Toml => {
                let Some(eq) = line.find('=') else {
                    return false;
                };
                let key = line[..eq].trim_end();
                if key.is_empty() || key.contains(['"', '\'']) {
                    return false;
                }
                self.push(self.at..self.at + key.len(), Token::Property);
                self.at += eq;
                true
            }
            Family::Yaml => {
                let offset = if line.starts_with("- ") { 2 } else { 0 };
                let body = &line[offset..];
                let Some(colon) = body.find(':') else {
                    return false;
                };
                let key = &body[..colon];
                let valid = !key.is_empty()
                    && key
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
                    && body[colon + 1..]
                        .chars()
                        .next()
                        .is_none_or(char::is_whitespace);
                if !valid {
                    return false;
                }
                let start = self.at + offset;
                self.push(start..start + key.len(), Token::Property);
                self.at = start + colon;
                true
            }
            _ => false,
        }
    }

    fn number(&mut self) {
        let start = self.at;
        if start > 0 && is_ident(self.bytes[start - 1]) {
            self.at += 1;
            return;
        }
        while self.at < self.bytes.len()
            && (self.bytes[self.at].is_ascii_alphanumeric()
                || self.bytes[self.at] == b'_'
                || (self.bytes[self.at] == b'.'
                    && self.bytes.get(self.at + 1).is_some_and(u8::is_ascii_digit)))
        {
            self.at += 1;
        }
        self.push(start..self.at, Token::Number);
    }

    fn word(&mut self) {
        let start = self.at;
        self.at += 1;
        let css = self.grammar.family == Family::Css;
        while self.at < self.bytes.len()
            && (is_ident(self.bytes[self.at]) || (css && self.bytes[self.at] == b'-'))
        {
            self.at += 1;
        }
        let word = &self.code[start..self.at];
        let case_insensitive = self.grammar.family == Family::Sql;
        let matches = |list: &[&str]| {
            list.iter().any(|k| {
                if case_insensitive {
                    k.eq_ignore_ascii_case(word)
                } else {
                    *k == word
                }
            })
        };
        let next = self.rest().trim_start_matches([' ', '\t']).bytes().next();
        let token = if matches(self.grammar.keywords) {
            Some(Token::Keyword)
        } else if matches(self.grammar.constants)
            || (self.grammar.family == Family::Shell && word.starts_with('$'))
        {
            Some(Token::Constant)
        } else if self.grammar.family == Family::Rust && next == Some(b'!') {
            Some(Token::Function)
        } else if css && next == Some(b':') {
            Some(Token::Property)
        } else if self.grammar.capitalized_types
            && word.as_bytes()[0].is_ascii_uppercase()
            && word.bytes().any(|b| b.is_ascii_lowercase())
        {
            Some(Token::Type)
        } else if next == Some(b'(') && !matches!(self.grammar.family, Family::Shell | Family::Css)
        {
            Some(Token::Function)
        } else {
            None
        };
        if let Some(token) = token {
            self.push(start..self.at, token);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tokens(lang: &str, code: &str) -> Vec<(String, Token)> {
        highlight(lang, code)
            .into_iter()
            .map(|(range, token)| (code[range].to_owned(), token))
            .collect()
    }

    #[test]
    fn rust_tokens() {
        let code = "// note\nfn main() { let x: Vec<u8> = vec![1, 2]; println!(\"hi {x:?}\"); }";
        let got = tokens("rust", code);
        assert!(got.contains(&("// note".into(), Token::Comment)));
        assert!(got.contains(&("fn".into(), Token::Keyword)));
        assert!(got.contains(&("main".into(), Token::Function)));
        assert!(got.contains(&("Vec".into(), Token::Type)));
        assert!(got.contains(&("\"hi {x:?}\"".into(), Token::String)));
        assert!(got.contains(&("1".into(), Token::Number)));
        assert!(got.contains(&("vec".into(), Token::Function)));
    }

    #[test]
    fn rust_lifetimes_are_not_strings() {
        let got = tokens("rs", "fn f<'a>(x: &'a str) -> &'a str { x }");
        assert!(got.iter().all(|(_, token)| *token != Token::String));
    }

    #[test]
    fn typescript_template_and_block_comment() {
        let code = "/* a\nb */ const s = `x\ny`; export function go() { return null }";
        let got = tokens("tsx", code);
        assert_eq!(got[0], ("/* a\nb */".into(), Token::Comment));
        assert!(got.contains(&("`x\ny`".into(), Token::String)));
        assert!(got.contains(&("null".into(), Token::Constant)));
        assert!(got.contains(&("go".into(), Token::Function)));
    }

    #[test]
    fn python_triple_quotes_and_hash_comments() {
        let code = "def f():\n    \"\"\"Doc\n    more\"\"\"\n    return None  # done";
        let got = tokens("py", code);
        assert!(got.contains(&("\"\"\"Doc\n    more\"\"\"".into(), Token::String)));
        assert!(got.contains(&("# done".into(), Token::Comment)));
        assert!(got.contains(&("None".into(), Token::Constant)));
    }

    #[test]
    fn shell_hash_inside_a_word_is_not_a_comment() {
        let got = tokens("bash", "echo a#b $HOME # c");
        assert!(got.contains(&("$HOME".into(), Token::Constant)));
        assert!(got.contains(&("# c".into(), Token::Comment)));
        assert!(!got.iter().any(|(text, _)| text.contains("#b")));
    }

    #[test]
    fn structured_keys() {
        let got = tokens("json", "{\"name\": \"tern\", \"n\": 1, \"ok\": true}");
        assert!(got.contains(&("\"name\"".into(), Token::Property)));
        assert!(got.contains(&("\"tern\"".into(), Token::String)));
        assert!(got.contains(&("true".into(), Token::Constant)));
        let got = tokens("toml", "[package]\nname = \"tern\"\n");
        assert!(got.contains(&("[package]".into(), Token::Type)));
        assert!(got.contains(&("name".into(), Token::Property)));
        let got = tokens("yaml", "jobs:\n  - run: echo hi\n");
        assert!(got.contains(&("jobs".into(), Token::Property)));
    }

    #[test]
    fn diff_lines() {
        let got = tokens("diff", "@@ -1 +1 @@\n-old\n+new\n same");
        assert_eq!(
            got,
            vec![
                ("@@ -1 +1 @@".into(), Token::Meta),
                ("-old".into(), Token::Removed),
                ("+new".into(), Token::Added),
            ]
        );
    }

    #[test]
    fn unknown_language_and_non_ascii_are_safe() {
        assert!(highlight("brainfuck", "+++").is_empty());
        let got = tokens("ts", "const é = \"ü\"; // 日本");
        assert!(got.contains(&("\"ü\"".into(), Token::String)));
        assert!(got.contains(&("// 日本".into(), Token::Comment)));
    }
}
