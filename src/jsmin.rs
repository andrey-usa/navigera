//! navigera's page scripts as they are sent: whole-line `//` comments,
//! blank lines and indentation taken out when navigera is compiled.
//!
//! The source keeps its comments; the page doesn't need them. Chrome
//! carries, parses and compiles every byte of a script sent to it: on the
//! 53 KB the click sends, 23 KB of comment lines and indentation cost
//! about 1.7 ms of compiling and 0.9 ms of carrying, each time a document
//! is first clicked (Chrome 153, local).
//!
//! Only what can't change what a script does goes. A line that starts
//! inside a template literal (or a string continued with a backslash) is
//! kept byte for byte, so no literal text changes; line breaks between
//! the lines kept stay, so semicolon insertion is the same. Comments after
//! code on a line stay too: telling those from a `//` in a regular
//! expression would need a full parser.

/// The script `$src` (a `&str` constant expression) stripped as the module
/// says, as a `&'static str`.
#[macro_export]
macro_rules! page_js {
    ($src:expr) => {{
        const SRC: &str = $src;
        const _: () = assert!(
            $crate::jsmin::balanced(SRC.as_bytes()),
            "page_js!: the script's quotes, templates or comments don't balance"
        );
        const LEN: usize = $crate::jsmin::strip(SRC.as_bytes(), &mut []);
        const OUT: [u8; LEN] = {
            let mut out = [0u8; LEN];
            $crate::jsmin::strip(SRC.as_bytes(), &mut out);
            out
        };
        match ::core::str::from_utf8(&OUT) {
            Ok(s) => s,
            Err(_) => panic!("page_js!: stripping split a character"),
        }
    }};
}

/// Lexer modes inside a line of code.
const CODE: u8 = 0;
const SINGLE: u8 = 1;
const DOUBLE: u8 = 2;
const BLOCK: u8 = 3;

/// Template literals nested this deep (through `${...}`) at most; deeper,
/// compiling fails.
const DEPTH: usize = 16;

/// Where the lexer is at a line's end: its mode, and the template stack
/// (each level a template's text, or a `${...}` in it with its open
/// braces counted).
struct Lexer {
    mode: u8,
    depth: usize,
    in_text: [bool; DEPTH],
    braces: [u32; DEPTH],
}

impl Lexer {
    /// Inside a template's text, or a quoted string carried on with a
    /// backslash: the next line is literal text.
    const fn literal(&self) -> bool {
        (self.depth > 0 && self.in_text[self.depth - 1]) || self.mode == SINGLE || self.mode == DOUBLE
    }

    /// Reads `line` (no newline in it) and updates the state.
    const fn read(&mut self, s: &[u8], from: usize, to: usize) {
        let mut k = from;
        while k < to {
            let c = s[k];
            let next = if k + 1 < to { s[k + 1] } else { 0 };
            if self.depth > 0 && self.in_text[self.depth - 1] {
                // A template's text.
                if c == b'\\' {
                    k += 2;
                    continue;
                }
                if c == b'`' {
                    self.depth -= 1;
                } else if c == b'$' && next == b'{' {
                    assert!(self.depth < DEPTH, "page_js!: templates nested too deep");
                    self.in_text[self.depth] = false;
                    self.braces[self.depth] = 0;
                    self.depth += 1;
                    k += 1;
                }
                k += 1;
                continue;
            }
            match self.mode {
                SINGLE | DOUBLE => {
                    if c == b'\\' {
                        k += 2;
                        continue;
                    }
                    if (self.mode == SINGLE && c == b'\'') || (self.mode == DOUBLE && c == b'"') {
                        self.mode = CODE;
                    }
                }
                BLOCK => {
                    if c == b'*' && next == b'/' {
                        self.mode = CODE;
                        k += 1;
                    }
                }
                _ => {
                    if c == b'/' && next == b'/' {
                        // The rest of the line is a comment.
                        return;
                    } else if c == b'/' && next == b'*' {
                        self.mode = BLOCK;
                        k += 1;
                    } else if c == b'\'' {
                        self.mode = SINGLE;
                    } else if c == b'"' {
                        self.mode = DOUBLE;
                    } else if c == b'`' {
                        assert!(self.depth < DEPTH, "page_js!: templates nested too deep");
                        self.in_text[self.depth] = true;
                        self.depth += 1;
                    } else if self.depth > 0 && c == b'{' {
                        self.braces[self.depth - 1] += 1;
                    } else if self.depth > 0 && c == b'}' {
                        if self.braces[self.depth - 1] == 0 {
                            // The end of a `${...}`: back in the template's text.
                            self.depth -= 1;
                        } else {
                            self.braces[self.depth - 1] -= 1;
                        }
                    }
                }
            }
            k += 1;
        }
        // A quote left open at a line's end is no string (those end on
        // their line unless a backslash carries them on): most likely one
        // inside a regular expression. Code again.
        if (self.mode == SINGLE || self.mode == DOUBLE) && !(to > from && s[to - 1] == b'\\') {
            self.mode = CODE;
        }
    }
}

/// `src` stripped (see the module) into `out` when it is long enough for
/// it (`&mut []` to only count); the stripped length.
pub const fn strip(src: &[u8], out: &mut [u8]) -> usize {
    let write = !out.is_empty();
    let mut lexer = Lexer { mode: CODE, depth: 0, in_text: [false; DEPTH], braces: [0; DEPTH] };
    // A kept line's newline is written before the next kept line, or at
    // the end where the source ends with one: a script ends where its last
    // kept line does, as the source did, with a newline or without.
    let (mut i, mut n, mut newline) = (0, 0, false);
    while i < src.len() {
        let mut end = i;
        while end < src.len() && src[end] != b'\n' {
            end += 1;
        }
        let (mut from, mut keep) = (i, true);
        if !lexer.literal() {
            while from < end && (src[from] == b' ' || src[from] == b'\t') {
                from += 1;
            }
            // In a block comment a `//` line may hold its end: kept.
            let comment = lexer.mode != BLOCK && from + 1 < end && src[from] == b'/' && src[from + 1] == b'/';
            keep = from < end && !comment;
        }
        if keep {
            if newline {
                if write {
                    out[n] = b'\n';
                }
                n += 1;
            }
            let mut k = from;
            while k < end {
                if write {
                    out[n] = src[k];
                }
                n += 1;
                k += 1;
            }
            newline = end < src.len();
            lexer.read(src, from, end);
        }
        i = end + 1;
    }
    if newline && src[src.len() - 1] == b'\n' {
        if write {
            out[n] = b'\n';
        }
        n += 1;
    }
    n
}

/// Whether the lexer ends `src` where it began: in code, with no template,
/// string or block comment open. Anything else means it misread the
/// script (a quote or backtick in a regular expression), and so might
/// have stripped inside a literal: [`page_js!`] refuses to compile it.
pub const fn balanced(src: &[u8]) -> bool {
    let mut lexer = Lexer { mode: CODE, depth: 0, in_text: [false; DEPTH], braces: [0; DEPTH] };
    let mut i = 0;
    while i < src.len() {
        let mut end = i;
        while end < src.len() && src[end] != b'\n' {
            end += 1;
        }
        lexer.read(src, i, end);
        i = end + 1;
    }
    lexer.mode == CODE && lexer.depth == 0
}

#[cfg(test)]
mod tests {
    fn strip(s: &str) -> String {
        let mut out = vec![0u8; super::strip(s.as_bytes(), &mut [])];
        super::strip(s.as_bytes(), &mut out);
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn comment_lines_blank_lines_and_indentation_go() {
        let src = "function f(a) {\n    // why\n\n    const b = a + 1; // kept\n        return b;\n}";
        assert_eq!(strip(src), "function f(a) {\nconst b = a + 1; // kept\nreturn b;\n}");
    }

    #[test]
    fn template_literal_lines_are_kept_byte_for_byte() {
        let src =
            "const t = `one\n    // not a comment\n\n  two ${a + `x\n  y`} three\n   end`;\n    // gone\n    z();";
        assert_eq!(strip(src), "const t = `one\n    // not a comment\n\n  two ${a + `x\n  y`} three\n   end`;\nz();");
    }

    #[test]
    fn strings_and_block_comments_do_not_open_templates() {
        // A backtick in a quoted string, a `//` in one, a block comment
        // over lines: none of them is a template, so the lines after are
        // stripped as usual.
        let src = "a('run `ax`');\n  b(\"http://x\");\n  /* one\n     // two\n  */\n    c();";
        assert_eq!(strip(src), "a('run `ax`');\nb(\"http://x\");\n/* one\n// two\n*/\nc();");
    }

    #[test]
    fn a_string_carried_on_by_a_backslash_is_kept() {
        let src = "const s = 'a\\\n    b';\n    d();";
        assert_eq!(strip(src), "const s = 'a\\\n    b';\nd();");
    }

    #[test]
    fn a_quote_in_a_regular_expression_does_not_carry_to_the_next_line() {
        let src = "const r = /[\"']/;\n    e();";
        assert_eq!(strip(src), "const r = /[\"']/;\ne();");
    }

    #[test]
    fn a_script_ending_on_a_dropped_line_ends_where_its_code_does() {
        assert_eq!(strip("f();\n  // last"), "f();");
        assert_eq!(strip("f();\n"), "f();\n");
    }

    #[test]
    fn an_unbalanced_script_is_told() {
        assert!(super::balanced(b"a(`x ${b} y`);\n'q';"));
        assert!(!super::balanced(b"a(`x\n y);"));
        assert!(!super::balanced(b"/* open"));
    }

    #[test]
    fn the_macro_gives_the_stripped_script() {
        const S: &str = crate::page_js!(concat!("x();\n", "    // c\n", "    y();"));
        assert_eq!(S, "x();\ny();");
    }
}
