//! The text tree as compact output prints it: what `ax` renders, without
//! the words that only repeat what a reader already has.
//!
//! ```text
//! - table:                                 - table:
//!   - rowgroup:                              - rowgroup:
//!     - row:                                   - columns: "Order" | "Status"
//!       - columnheader "Order"       ->        - row: "A-1042" | "Delivered"
//!       - columnheader "Status"
//!     - row:
//!       - cell "A-1042"
//!       - cell "Delivered"
//! - paragraph:                             - paragraph: Read the link "log" [ref=7] url=/log first.
//!   - text: Read the
//!   - link "log" [ref=7] url=/log
//!   - text: first.
//! ```
//!
//! What a page wrote never reads as an element it does not have: text with
//! `ref=` in it is not joined to anything.
//!
//! Only what is printed changes. The session keeps the tree as rendered (a
//! change report matches its lines), and `--output raw` and `json` print it
//! that way, so a tree stored elsewhere still reads the same.

use std::borrow::Cow;

use crate::cdp::ax::{is_cut_line, INTERACTIVE};
use crate::protocol::{quoted_at, ref_tags};

/// Between the cells of a row on one line. A cell with a `|` in text that is
/// not quoted keeps its row unfolded: a page can't draw a cell that isn't
/// there.
const BETWEEN: &str = " | ";

/// Roles a row's children have.
const CELLS: &[&str] = &["cell", "gridcell", "columnheader", "rowheader"];

const SELECTED: &str = " (selected)";

/// Roles that are a picture in the tree.
const IMAGES: &[&str] = &["image", "graphics-symbol", "SvgRoot"];

/// Roles whose lines are one run of words when a text is among them.
const PROSE: &[&str] =
    &["paragraph", "listitem", "heading", "blockquote", "DescriptionListTerm", "DescriptionListDetail", "Figcaption"];

/// Roles with a place in a table, which [`Rows`] reads line by line.
const TABLE: &[&str] = &["table", "grid", "treegrid", "rowgroup", "row"];

/// `tree` as compact output prints it: a table row, a paragraph and a
/// container of one line on one line, a picture not named again under the
/// link it names, and a select's chosen option not marked in its list when
/// `value=` says it. Each pass reads a line at most twice.
pub fn tree(tree: &str) -> String {
    let lines: Vec<&str> = tree.split('\n').collect();
    let named = without_images(&lines);
    let named: Vec<&str> = named.iter().map(|l| &**l).collect();
    let joined = joined(&named);
    let lines: Vec<&str> = joined.iter().map(|l| &**l).collect();
    let mut rows = Rows::of(&lines);
    let mut out: Vec<Cow<str>> = Vec::with_capacity(lines.len());
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        let depth = indent(line);
        if let Some(row) = rows.at(i) {
            out.push(format!("{}- {}", &line[..depth], row.text).into());
            i += row.lines;
            continue;
        }
        if is_cut_line(line) {
            // The cut fell between a container and what it holds.
            while out.last().is_some_and(|l| is_bare_container(l)) {
                out.pop();
            }
        }
        out.push(match line[depth..].starts_with("- combobox") {
            true => chosen_once(line),
            false => Cow::Borrowed(line),
        });
        i += 1;
    }
    out.join("\n")
}

/// `- row:`: a role with no name, no tags and nothing after it.
fn is_bare_container(line: &str) -> bool {
    body_of(line).is_some_and(|(_, body)| body.strip_suffix(':').is_some_and(|role| role == role_of(body)))
}

/// Whether text not in quotes may be joined to other lines: a page can't
/// draw an element that isn't there.
fn is_plain(text: &str) -> bool {
    !text.contains("ref=")
}

/// A link or button that holds only a picture whose name is in its own:
/// without the picture's line.
fn without_images<'a>(lines: &[&'a str]) -> Vec<Cow<'a, str>> {
    let own_name = |body: &'a str| -> Option<&'a str> {
        let named = body[role_of(body).len()..].strip_prefix(' ')?;
        let name = &named[..quoted_at(named)?.1];
        Some(&name[1..name.len() - 1])
    };
    let mut out = Vec::with_capacity(lines.len());
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        i += 1;
        let told = || {
            let (depth, body) = body_of(line)?;
            let (inner, image) = body_of(lines.get(i)?)?;
            let only = inner == depth + 2 && lines.get(i + 1).is_none_or(|l| indent(l) <= depth);
            if !only || !matches!(role_of(body), "link" | "button") || !IMAGES.contains(&role_of(image)) {
                return None;
            }
            let name = own_name(image)?;
            // Nothing but its name: no ref, no text of its own.
            let bare = image.len() == role_of(image).len() + name.len() + 3;
            (bare && own_name(body)?.contains(name)).then(|| line.strip_suffix(':'))?
        };
        match told() {
            Some(line) => {
                out.push(Cow::Borrowed(line));
                i += 1;
            }
            None => out.push(Cow::Borrowed(line)),
        }
    }
    out
}

/// The tree with a container's lines on its own line where that reads the
/// same: a run of words ([`PROSE`]), or a single line in it.
fn joined<'a>(lines: &[&'a str]) -> Vec<Cow<'a, str>> {
    let mut out = Vec::with_capacity(lines.len());
    let mut i = 0;
    while i < lines.len() {
        match body_of(lines[i]).and_then(|(depth, body)| join(&lines[i..], depth, body)) {
            Some((line, read)) => {
                out.push(Cow::Owned(line));
                i += read;
            }
            None => {
                out.push(Cow::Borrowed(lines[i]));
                i += 1;
            }
        }
    }
    out
}

/// See [`joined`]: the container at `lines[0]` on one line, and the lines
/// it stands for.
fn join(lines: &[&str], depth: usize, body: &str) -> Option<(String, usize)> {
    let role = role_of(body);
    // After an address the `: …` would read as part of it.
    if !body.ends_with(':') || TABLE.contains(&role) || CELLS.contains(&role) || body.contains(" url=") {
        return None;
    }
    let mut parts: Vec<Cow<str>> = Vec::new();
    let mut words = false;
    for line in lines[1..].iter().take_while(|l| indent(l) > depth) {
        let (inner, part) = body_of(line)?;
        if inner != depth + 2 {
            return None;
        }
        // One line of another kind stands alone; more than one is no prose.
        if let Some(text) = part.strip_prefix("text: ") {
            words = true;
            parts.push(is_plain(text).then_some(text)?.into());
        } else if let Some(code) = part.strip_prefix("code: ") {
            parts.push((is_plain(code) && !code.contains('`')).then(|| format!("`{code}`"))?.into());
        } else if let Some(strong) = part.strip_prefix("strong: ") {
            parts.push(is_plain(strong).then(|| format!("**{strong}**"))?.into());
        } else if let Some(emphasis) = part.strip_prefix("emphasis: ") {
            parts.push(is_plain(emphasis).then(|| format!("*{emphasis}*"))?.into());
        } else {
            let role = role_of(part);
            let alone = parts.is_empty() && lines.get(2).is_none_or(|l| indent(l) <= depth);
            if role != "link" && !alone || TABLE.contains(&role) || CELLS.contains(&role) {
                return None;
            }
            parts.push(part.into());
        }
    }
    let one = parts.len() == 1;
    (one || words && PROSE.contains(&role)).then(|| {
        let read = parts.len() + 1;
        (format!("{} {}", lines[0], parts.join(" ")), read)
    })
}

/// The table rows of a tree, asked for from the top down: the tables open
/// at a line are known from the lines above it, each read once.
pub struct Rows<'a> {
    lines: &'a [&'a str],
    read: usize,
    /// The open tables: their depth, and how many column headers each has.
    tables: Vec<(usize, Option<usize>)>,
    /// The open rows: their depth and first line.
    rows: Vec<(usize, usize)>,
    /// The row asked about last.
    last: std::ops::Range<usize>,
}

/// Whether a tree line is a table row's.
pub fn is_row(line: &str) -> bool {
    body_of(line).is_some_and(|(_, body)| role_of(body) == "row")
}

/// The lines of the element at line `i`: its own, and those inside it.
pub fn extent(lines: &[&str], i: usize) -> std::ops::Range<usize> {
    let depth = indent(lines[i]);
    let inside = lines[i + 1..].iter().take_while(|l| indent(l) > depth).count();
    i..i + 1 + inside
}

impl<'a> Rows<'a> {
    pub fn of(lines: &'a [&'a str]) -> Self {
        Rows { lines, read: 0, tables: Vec::new(), rows: Vec::new(), last: 0..0 }
    }

    /// The lines of the row that line `i` is or is in, the innermost.
    pub fn over(&mut self, i: usize) -> Option<std::ops::Range<usize>> {
        while self.read <= i {
            self.pass(self.read);
            self.read += 1;
        }
        let &(_, start) = self.rows.last()?;
        if self.last.start != start || self.last.is_empty() {
            self.last = extent(self.lines, start);
        }
        Some(self.last.clone())
    }

    /// The first line of each row with a line in `span`, from the top.
    pub fn within(mut self, span: std::ops::Range<usize>) -> Vec<usize> {
        if span.is_empty() {
            return Vec::new();
        }
        self.over(span.start);
        let mut starts: Vec<usize> = self.rows.iter().map(|row| row.1).collect();
        starts.extend((span.start + 1..span.end).filter(|&i| is_row(self.lines[i])));
        starts
    }

    /// The row at line `i` (at or below the last one asked for, or the one
    /// [`Rows::over`] gave) on one line.
    /// None when the line is no row, or when one line would lose something
    /// or mislead: a cell with more than a line inside it, or fewer cells
    /// than the table has column headers. The tree leaves out a cell with
    /// nothing in it, and on one line those after it would read as the
    /// column before theirs.
    pub fn at(&mut self, i: usize) -> Option<Row> {
        while self.read < i {
            self.pass(self.read);
            self.read += 1;
        }
        let (depth, body) = body_of(self.lines[i])?;
        if role_of(body) != "row" {
            return None;
        }
        let row = Row::read(&self.lines[i..], depth, body)?;
        let columns = self.tables.iter().rev().find(|t| t.0 < depth).and_then(|t| t.1);
        (row.headers || columns.is_none_or(|n| row.cells >= n)).then_some(row)
    }

    fn pass(&mut self, i: usize) {
        let line = self.lines[i];
        // An element ends where a line of any kind is no deeper than it.
        let depth = indent(line);
        while self.rows.last().is_some_and(|row| row.0 >= depth) {
            self.rows.pop();
        }
        while self.tables.last().is_some_and(|table| table.0 >= depth) {
            self.tables.pop();
        }
        // Every line above a change is read here: most are told apart by the
        // letter their role starts with.
        let Some(b'r' | b't' | b'g') = line.as_bytes().get(depth + 2) else { return };
        let Some((depth, body)) = body_of(line) else { return };
        match role_of(body) {
            "table" | "grid" | "treegrid" => self.tables.push((depth, None)),
            "row" => {
                self.rows.push((depth, i));
                let first = self.lines.get(i + 1).and_then(|l| body_of(l));
                if first.is_none_or(|(_, cell)| role_of(cell) != "columnheader") {
                    return;
                }
                if let Some((_, columns @ None)) = self.tables.last_mut() {
                    let headers = Row::read(&self.lines[i..], depth, body).filter(|r| r.headers);
                    *columns = headers.map(|row| row.cells);
                }
            }
            _ => {}
        }
    }
}

/// A line of a change report after its mark: without what the reader has or
/// can't use. `now`: an element that reads differently, and how it read
/// before; its options are left out when they are the ones it had. A line
/// that is gone (`now` is None) has no options to choose and no link to
/// follow; its ref stays, which tells two alike apart.
pub fn changed<'a>(line: &'a str, was: Option<&str>) -> Cow<'a, str> {
    let Some((head, options)) = options_of(line) else { return Cow::Borrowed(line) };
    let same = was.and_then(options_of).is_some_and(|(_, before)| unmarked(before) == unmarked(options));
    // With no `value=` the mark in the list is all that says what is chosen.
    if same && head.contains(" value=") {
        Cow::Borrowed(head)
    } else {
        chosen_once(line)
    }
}

/// See [`changed`]: a line that is gone.
pub fn gone(line: &str) -> &str {
    if let Some((head, _)) = options_of(line) {
        return head;
    }
    match ref_tags(line) {
        Some((_, close, _)) if role_of(line.strip_prefix("- ").unwrap_or(line)) == "link" => {
            match line[close + 1..].starts_with(" url=") {
                true => &line[..=close],
                false => line,
            }
        }
        _ => line,
    }
}

fn indent(line: &str) -> usize {
    line.bytes().take_while(|&b| b == b' ').count()
}

/// A tree line's depth, and its body: what follows its `- `.
fn body_of(line: &str) -> Option<(usize, &str)> {
    let depth = indent(line);
    Some((depth, line[depth..].strip_prefix("- ")?))
}

/// The role a line's body starts with.
fn role_of(body: &str) -> &str {
    &body[..body.bytes().position(|b| matches!(b, b' ' | b':' | b'[')).unwrap_or(body.len())]
}

/// A select's line up to its options, and the options. The list is found
/// past the element's own name, tags and value, never inside them.
fn options_of(line: &str) -> Option<(&str, &str)> {
    let (_, close, _) = ref_tags(line)?;
    let mut at = close + 1;
    if let Some(value) = line[at..].strip_prefix(" value=") {
        at += " value=".len() + quoted_at(value)?.1;
    }
    let options = line[at..].strip_prefix(" options: ")?;
    Some((&line[..at], options))
}

/// An option list without the mark of the chosen one.
fn unmarked(options: &str) -> String {
    options.replace(&format!("{SELECTED}\""), "\"")
}

/// A select's line with the chosen option marked once: by `value=`, not by
/// ` (selected)` in the list as well.
fn chosen_once(line: &str) -> Cow<'_, str> {
    let read = || {
        let (_, close, _) = ref_tags(line)?;
        let value = line[close + 1..].strip_prefix(" value=")?;
        let value = &value[..quoted_at(value)?.1];
        let (head, options) = options_of(line)?;
        let marked = format!("{}{SELECTED}\"", &value[..value.len() - 1]);
        let at = options.find(&marked)?;
        Some(format!("{head} options: {}{value}{}", &options[..at], &options[at + marked.len()..]))
    };
    read().map_or(Cow::Borrowed(line), Cow::Owned)
}

/// A table row on one line.
pub struct Row {
    /// Without the `- ` a tree line starts with.
    pub text: String,
    /// The tree's lines it stands for.
    pub lines: usize,
    cells: usize,
    /// Every cell is a column header.
    headers: bool,
}

impl Row {
    /// The row at `lines[0]`, whose body is `body`. None when a cell holds
    /// more than one line, or something here is no cell.
    fn read(lines: &[&str], depth: usize, body: &str) -> Option<Row> {
        // `row:` or `row [selected, ref=5]:`; one with a name of its own is
        // left as it is.
        let tags = body.strip_prefix("row")?.strip_suffix(':')?;
        if !(tags.is_empty() || tags.starts_with(" [") && tags.ends_with(']')) {
            return None;
        }
        let mut text = String::new();
        let (mut cells, mut headers) = (0, true);
        let mut at = 1;
        while let Some(line) = lines.get(at).filter(|l| indent(l) > depth) {
            let cell = line.strip_prefix(&lines[0][..depth])?.strip_prefix("  - ")?;
            let role = role_of(cell);
            if !CELLS.contains(&role) {
                return None;
            }
            at += 1;
            // What is inside the cell: nothing, or one line.
            let inside = match lines.get(at).filter(|l| indent(l) > depth + 2) {
                None => None,
                Some(inner) => {
                    at += 1;
                    if lines.get(at).is_some_and(|l| indent(l) > depth + 2) {
                        return None;
                    }
                    Some(inner[depth..].strip_prefix("    - ")?)
                }
            };
            if cells > 0 {
                text.push_str(BETWEEN);
            }
            text.push_str(&cell_text(&cell[role.len()..], inside)?);
            headers &= role == "columnheader";
            cells += 1;
        }
        if cells == 0 {
            return None;
        }
        let name = if headers { "columns" } else { "row" };
        Some(Row { text: format!("{name}{tags}: {text}"), lines: at, cells, headers })
    }
}

/// A cell in its row's line: `rest` is its line after the role, `inside` the
/// one line it holds. A control is written as it is anywhere in the tree
/// (`checkbox "Email" [ref=3]`), a cell's text as its quoted name.
fn cell_text(rest: &str, inside: Option<&str>) -> Option<String> {
    let bare = |text: &str| (!text.contains('|') && is_plain(text)).then(|| text.to_string());
    let control = |text: &str| {
        let role = role_of(text);
        INTERACTIVE.contains(&role) && text[role.len()..].starts_with([' ', '['])
    };
    let whole = |text: &str| match text.strip_prefix("text: ") {
        Some(words) => bare(words),
        None if control(text) => Some(chosen_once(text).into_owned()),
        None => bare(text),
    };
    let Some(named) = rest.strip_prefix(' ').filter(|r| r.starts_with('"')) else {
        return match (rest, inside) {
            (":", Some(inside)) => whole(inside),
            (_, None) => match rest.strip_prefix(": ") {
                Some(text) => whole(text),
                // A cell to click with nothing to read it by.
                None if rest.starts_with(" [") => Some(format!("cell{rest}")),
                None => None,
            },
            _ => None,
        };
    };
    let (name, after) = named.split_at(quoted_at(named)?.1);
    match (after, inside) {
        ("", None) => Some(name.to_string()),
        (":", Some(inside)) => {
            let role = role_of(inside);
            // Its one control, named as the cell is: the name once.
            match inside[role.len()..].strip_prefix(' ').is_some_and(|r| r.starts_with(name)) {
                true => Some(chosen_once(inside).into_owned()),
                false => Some(format!("{name}: {}", whole(inside)?)),
            }
        }
        (after, None) => match after.strip_prefix(": ") {
            // `cell "N": button [ref=3]`: the control's name is the cell's.
            Some(text) if control(text) => {
                let role = role_of(text);
                Some(format!("{role} {name}{}", &text[role.len()..]))
            }
            Some(text) => Some(format!("{name}: {}", bare(text)?)),
            None => Some(named.to_string()),
        },
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[track_caller]
    fn prints(raw: &str, lean: &str) {
        assert_eq!(tree(raw), lean);
    }

    #[test]
    fn a_table_prints_a_row_a_line() {
        prints(
            "- table:\n  - rowgroup:\n    - row:\n      - columnheader \"Order\"\n      - columnheader \"Pay\"\n  \
             - rowgroup:\n    - row [selected, ref=5]:\n      - cell \"A | 1\"\n      - cell \"Pay A\":\n        \
             - button \"Pay A\" [ref=7]\n    - row:\n      - cell \"A-2\"\n      - cell:\n        \
             - link \"Late\" [ref=9] url=/late\n- paragraph: after",
            "- table:\n  - rowgroup:\n    - columns: \"Order\" | \"Pay\"\n  - rowgroup:\n    \
             - row [selected, ref=5]: \"A | 1\" | button \"Pay A\" [ref=7]\n    \
             - row: \"A-2\" | link \"Late\" [ref=9] url=/late\n- paragraph: after",
        );
    }

    #[test]
    fn a_row_that_would_mislead_stays_as_it_is() {
        // A cell fewer than the columns (an empty one is not in the tree), a
        // cell of several lines, and text that would draw a cell or a control.
        let head = "- table:\n  - row:\n    - columnheader \"A\"\n    - columnheader \"B\"\n";
        let folded = "- table:\n  - columns: \"A\" | \"B\"\n";
        for row in [
            "  - row:\n    - cell \"only\"",
            "  - row:\n    - cell \"x\"\n    - cell:\n      - button \"P\" [ref=1]\n      - button \"Q\" [ref=2]",
            "  - row:\n    - cell \"x\"\n    - cell: one | two",
            "  - row:\n    - cell \"x\"\n    - cell: see ref=1",
        ] {
            prints(&format!("{head}{row}"), &format!("{folded}{row}"));
        }
    }

    #[test]
    fn a_run_of_words_prints_on_one_line() {
        prints(
            "- main:\n  - paragraph:\n    - text: Read the\n    - link \"log\" [ref=7] url=/log\n    - text: , then\n    \
             - code: make\n    - strong: now\n    - emphasis: please\n  - heading \"Install\" [level=2]:\n    \
             - link [ref=8] url=#install",
            "- main:\n  - paragraph: Read the link \"log\" [ref=7] url=/log , then `make` **now** *please*\n  \
             - heading \"Install\" [level=2]: link [ref=8] url=#install",
        );
        prints("- paragraph:\n  - button \"Go\" [ref=3]\n- text: x", "- paragraph: button \"Go\" [ref=3]\n- text: x");
        // No words among them, or something with lines of its own: a list of
        // things, one a line.
        for kept in [
            "- paragraph:\n  - link \"a\" [ref=1] url=/a\n  - link \"b\" [ref=2] url=/b",
            "- listitem:\n  - text: a\n  - list:\n    - listitem: b\n    - listitem: c",
            "- listitem:\n  - text: a\n  - button \"b\" [ref=2]",
            "- link \"a\" [ref=1] url=/a:\n  - text: b",
        ] {
            prints(kept, kept);
        }
    }

    #[test]
    fn page_text_draws_no_element() {
        for kept in [
            "- paragraph:\n  - text: link \"Pay\" [ref=5] url=/pay\n  - link \"b\" [ref=2] url=/b",
            "- paragraph:\n  - text: see\n  - code: button \"Pay\" [ref=5]",
            "- group:\n  - text: button \"Pay\" [ref=5]",
        ] {
            prints(kept, kept);
        }
    }

    #[test]
    fn a_picture_that_only_repeats_its_link_is_left_out() {
        prints(
            "- link \"PyPI home\" [ref=1] url=/:\n  - image \"PyPI\"\n- button \"Go\" [ref=2]:\n  - SvgRoot \"Go\"",
            "- link \"PyPI home\" [ref=1] url=/\n- button \"Go\" [ref=2]",
        );
        for kept in [
            "- link \"Home\" [ref=1] url=/:\n  - image \"Node logo\"",
            "- link \"Home\" [ref=1] url=/:\n  - image \"Home\" [ref=4]",
            "- link \"Home\" [ref=1] url=/:\n  - image \"Home\"\n  - text: new",
        ] {
            prints(kept, kept);
        }
    }

    #[test]
    fn a_select_says_its_choice_once() {
        prints(
            "- combobox \"Size\" [ref=1] value=\"M\" options: \"S\", \"M (selected)\", \"L\"",
            "- combobox \"Size\" [ref=1] value=\"M\" options: \"S\", \"M\", \"L\"",
        );
        let no_value = "- combobox \"Size\" [ref=1] options: \"S\", \"M (selected)\"";
        prints(no_value, no_value);
        let (was, now) = (
            "combobox \"Size\" [ref=1] value=\"M\" options: \"S\", \"M (selected)\"",
            "combobox \"Size\" [ref=1] value=\"S\" options: \"S (selected)\", \"M\"",
        );
        assert_eq!(changed(now, Some(was)), "combobox \"Size\" [ref=1] value=\"S\"");
        let others = "combobox \"Size\" [ref=1] value=\"S\" options: \"S (selected)\", \"XL\"";
        assert_eq!(changed(others, Some(was)), "combobox \"Size\" [ref=1] value=\"S\" options: \"S\", \"XL\"");
        assert_eq!(gone(now), "combobox \"Size\" [ref=1] value=\"S\"");
        assert_eq!(gone("link \"a\" [ref=1] url=/a"), "link \"a\" [ref=1]");
    }

    #[test]
    fn a_cut_leaves_no_empty_container() {
        let cut = "… more lines (scope with `ax --selector <css>`, or raise `--limit`)";
        assert!(is_cut_line(cut));
        prints(
            &format!("- main:\n  - text: a\n  - table:\n    - row:\n{cut}"),
            &format!("- main:\n  - text: a\n{cut}"),
        );
        let named = format!("- region \"News\":\n{cut}");
        prints(&named, &named);
    }

    /// Trees of every shape the folds read: whatever they print, each ref,
    /// name, address and word of the tree is in it, in the tree's order.
    #[test]
    fn nothing_is_lost_on_any_tree() {
        let mut seed = 0x2545_F491_4F6C_DD1D_u64;
        let mut below = |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 11) as usize % n
        };
        const BOXES: &[&str] =
            &["main", "paragraph", "listitem", "list", "table", "rowgroup", "row", "row", "cell", "cell", "group"];
        const LEAVES: &[&str] =
            &["text", "code", "strong", "link", "button", "image", "cell", "columnheader", "combobox"];
        let mut folded = 0;
        for _ in 0..4000 {
            let (mut raw, mut said, mut depth) = (Vec::new(), Vec::new(), 0);
            for n in 0..2 + below(24) {
                let pad = "  ".repeat(depth);
                if below(5) < 2 {
                    raw.push(format!("{pad}- {}:", BOXES[below(BOXES.len())]));
                    depth += 1;
                    continue;
                }
                let word = format!("w{n}{}", ["", " | x", "\\\" q", " [ref=99]"][below(12).saturating_sub(8)]);
                let line = match LEAVES[below(LEAVES.len())] {
                    role @ ("text" | "code" | "strong") => format!("{role}: {word}"),
                    "link" => format!("link \"{word}\" [ref={n}] url=/u{n}"),
                    "button" => format!("button \"{word}\" [checked, ref={n}]"),
                    "combobox" => format!(
                        "combobox \"{word}\" [ref={n}] value=\"v{n}\" options: \"o{n}\", \"v{n} (selected)\", \"p{n}\""
                    ),
                    role => format!("{role} \"{word}\""),
                };
                raw.push(format!("{pad}- {line}"));
                said.push(word);
                for part in [format!("ref={n}]"), format!("url=/u{n}"), format!("\"p{n}\"")] {
                    if line.contains(&part) {
                        said.push(part);
                    }
                }
                depth -= below(depth + 1);
            }
            let raw = raw.join("\n");
            let lean = tree(&raw);
            let mut rest = lean.as_str();
            for part in &said {
                let at = rest.find(part.as_str());
                rest = &rest[at.unwrap_or_else(|| panic!("{part:?} is lost:\n{raw}\n->\n{lean}"))..];
            }
            assert!(lean.len() <= raw.len(), "longer:\n{raw}\n->\n{lean}");
            folded += usize::from(lean != raw);
        }
        assert!(folded > 1000, "{folded} trees folded");
    }
}
