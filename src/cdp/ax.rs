//! Accessibility snapshot rendering: Chrome's `Accessibility.getFullAXTree`
//! nodes in, an indented text tree for agents out.
//!
//! ```text
//! page "Acme — Cart" http://127.0.0.1:8000/cart
//! - banner:
//!   - link "Acme Supply" [ref=12] url=/
//!   - navigation "Main":
//!     - link "Products" [ref=15] url=/products
//! - heading "Your cart" [level=1]
//! - list:
//!   - listitem:
//!     - text: Brass Sprocket × 2
//!     - button "Remove" [ref=48]
//! - combobox "Country" [ref=51] value="Canada" options: "United States", "Canada", "Mexico"
//! ```
//!
//! Why a tree and not a flat list: in a product grid every "Add to cart"
//! button has the same name; only the nesting says which product it belongs
//! to. Wrapper nodes (`generic`, `none`, label boxes) are collapsed into
//! their children, text that repeats an ancestor's name is dropped, and refs
//! (`backendNodeId`s, usable with `click`/`fill`/`select`/… `--ref`) are
//! only printed on nodes an agent can act on, so a 500-card listing stays a
//! fraction of the raw tree's size.

use std::borrow::Cow;

use super::fxhash::{FxMap, FxSet};

use serde_json::Value;

/// Roles an agent can act on; always get a ref.
pub const INTERACTIVE: &[&str] = &[
    "button",
    "link",
    "textbox",
    "searchbox",
    "checkbox",
    "radio",
    "combobox",
    "listbox",
    "option",
    "menuitem",
    "menuitemcheckbox",
    "menuitemradio",
    "tab",
    "switch",
    "slider",
    "spinbutton",
    "treeitem",
    "DisclosureTriangle",
];

/// Roles that only wrap other nodes: collapsed (children promoted) unless
/// they are focusable or carry a name of their own.
const WRAPPERS: &[&str] = &[
    "generic",
    "none",
    "presentation",
    "LabelText",
    "LayoutTable",
    "LayoutTableRow",
    "LayoutTableCell",
    "Section",
    "Div",
    "Pre",
];

/// Roles never printed (their text is carried by the parent).
const SILENT: &[&str] = &["InlineTextBox", "LineBreak"];

/// Roles whose accessible name may come from their content (ARIA "name
/// from content", plus Chrome's text and disclosure roles). Any other role
/// is named by its author (aria-label, a caption, a legend) or not at all.
const NAME_FROM_CONTENT: &[&str] = &[
    "button",
    "cell",
    "checkbox",
    "columnheader",
    "gridcell",
    "heading",
    "link",
    "menuitem",
    "menuitemcheckbox",
    "menuitemradio",
    "option",
    "radio",
    "row",
    "rowheader",
    "sectionhead",
    "switch",
    "tab",
    "tooltip",
    "treeitem",
    "term",
    "StaticText",
    "LabelText",
    "DisclosureTriangle",
];

/// A page URL's origin (`http://host:port`, empty when it has none) and the
/// URL without its fragment: [`Options::origin`] and [`Options::page`].
pub fn origin_and_page(url: &str) -> (String, String) {
    let origin =
        url.find("://").and_then(|i| url[i + 3..].find('/').map(|j| url[..i + 3 + j].to_string())).unwrap_or_default();
    let page = url.split_once('#').map_or(url, |(doc, _)| doc).to_string();
    (origin, page)
}

/// Rendering options.
#[derive(Clone, Debug, Default)]
pub struct Options {
    /// Print a ref on every node with a DOM node, not just actionable ones.
    pub all_refs: bool,
    /// Stop after this many lines (0 = unlimited).
    pub limit: usize,
    /// Render only the subtree of the node with this backend DOM node id.
    pub root_backend_id: Option<u64>,
    /// Page origin (`http://host:port`) for shortening same-origin link urls.
    pub origin: String,
    /// The page's URL without its fragment: a link to a fragment of this
    /// page prints as `url=#fragment`, read against the header's URL.
    pub page: String,
    /// What the page makes clickable beyond the tree's actionable roles.
    pub clicks: Clickables,
    /// The lazy walk gives up (and the caller reads the whole tree in one
    /// call instead) once it projects more child fetches than this to reach
    /// the limit. `None`: no budget.
    pub lazy_budget: Option<usize>,
    /// Texts, names and values in full (`ax --full-text`), not cut at
    /// [`TEXT_MAX`] / [`NAME_MAX`].
    pub full_text: bool,
}

/// Fetched nodes the lazy walk reaches before it projects its total from
/// the lines they gave.
pub const LAZY_PROBE: usize = 24;

/// Elements a user could click though the tree gives them no actionable
/// role (a `<div>` row with a click handler, an icon `<span>`), by backend
/// node id; and `#id` / `.class` per element, printed for actionable nodes
/// with no name or text, so `[ref=7]` and `[ref=8]` aren't two blanks.
#[derive(Clone, Debug, Default)]
pub struct Clickables {
    pub nodes: FxSet<u64>,
    pub hints: FxMap<u64, String>,
    /// The page's own text of a marked element, for one the tree shows
    /// without any (a label Chrome leaves out with its hidden control).
    pub texts: FxMap<u64, String>,
}

/// One frame's AX nodes, spliced under the AX node of its owner element
/// (`<iframe>` backend node id): Chrome's JSON, or [`Node`]s.
#[derive(Clone)]
pub struct Frame<N = Value> {
    pub owner_backend_id: u64,
    pub nodes: Vec<N>,
}

impl Frame {
    /// The tree holds the very `<iframe>` this frame is in. That element is
    /// in the parent document, never in the frame's own, so this is not the
    /// frame's tree: the engine answered with a parent's. Printed under its
    /// owner it would hold itself again, without end.
    pub fn is_a_parents(&self) -> bool {
        self.nodes.iter().any(|n| n.get("backendDOMNodeId").and_then(Value::as_u64) == Some(self.owner_backend_id))
    }
}

/// A node as the printer reads it: the parts of Chrome's `AXNode` it uses.
/// Chrome's JSON is read into these ([`Node::from_value`]); the tree built
/// from a DOM snapshot is made of them directly, without a JSON map per
/// node.
#[derive(Clone, Debug, Default)]
pub struct Node {
    pub id: String,
    pub parent: Option<String>,
    pub children: Vec<String>,
    pub backend: Option<u64>,
    pub ignored: bool,
    /// Most roles are the engine's fixed names, so borrowed.
    pub role: Cow<'static, str>,
    /// The name, value and description as text ("" when there is none).
    pub name: String,
    pub value: String,
    pub description: String,
    /// Properties in order: each name with its `value.value`.
    pub props: Vec<(Cow<'static, str>, Option<Value>)>,
}

impl Node {
    pub fn from_value(v: &Value) -> Node {
        let text = |key: &str| match v.get(key).and_then(|f| f.get("value")) {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Number(n)) => n.to_string(),
            _ => String::new(),
        };
        let props = v
            .get("properties")
            .and_then(Value::as_array)
            .map(|props| {
                props
                    .iter()
                    .filter_map(|p| {
                        let name = Cow::Owned(p.get("name")?.as_str()?.to_string());
                        Some((name, p.get("value").and_then(|v| v.get("value")).cloned()))
                    })
                    .collect()
            })
            .unwrap_or_default();
        Node {
            id: v.get("nodeId").and_then(Value::as_str).unwrap_or("").to_string(),
            parent: v.get("parentId").and_then(Value::as_str).map(str::to_string),
            children: child_ids(v),
            backend: v.get("backendDOMNodeId").and_then(Value::as_u64),
            ignored: v.get("ignored").and_then(Value::as_bool).unwrap_or(false),
            role: Cow::Owned(
                v.get("role").and_then(|r| r.get("value")).and_then(Value::as_str).unwrap_or("").to_string(),
            ),
            name: text("name"),
            value: text("value"),
            description: text("description"),
            props,
        }
    }

    /// A property's value (`checked`, `level`, `url`, …).
    pub fn prop(&self, name: &str) -> Option<&Value> {
        self.props.iter().find(|(n, _)| n == name).and_then(|(_, v)| v.as_ref())
    }
}

/// The end of the line that closes a tree cut at its line limit (after
/// "… N more lines" or "… more lines").
const CUT_TAIL: &str = " (scope with `ax --selector <css>`, or raise `--limit`)";

/// Whether a line is the one that closes a tree cut at its line limit.
pub fn is_cut_line(line: &str) -> bool {
    line.starts_with("… ") && line.ends_with(CUT_TAIL) && line.contains("more lines")
}

pub struct Rendered {
    pub text: String,
    /// Lines emitted before truncation.
    pub lines: usize,
    /// Lines dropped by `limit`.
    pub truncated: usize,
    /// Texts, names and values cut short, and the characters they left out.
    pub cuts: usize,
    pub cut_chars: usize,
    /// Each printed ref's element by its role and full name, in document
    /// order: what finds it again once a re-render replaced it.
    pub refs: Vec<(u64, String, String)>,
}

fn text_of<'n>(node: &'n Node, key: &str) -> Cow<'n, str> {
    squashed(match key {
        "name" => &node.name,
        "value" => &node.value,
        "description" => &node.description,
        _ => "",
    })
}

/// [`squash`], borrowed when there is nothing to collapse (a tree made from
/// a snapshot squashes its texts already).
fn squashed(s: &str) -> Cow<'_, str> {
    let mut after_space = true;
    for c in s.chars() {
        if c.is_whitespace() {
            if after_space || c != ' ' {
                return Cow::Owned(squash(s));
            }
            after_space = true;
        } else {
            after_space = false;
        }
    }
    if after_space && !s.is_empty() {
        return Cow::Owned(squash(s));
    }
    Cow::Borrowed(s)
}

/// Collapse runs of whitespace (AX names keep the page's newlines/indent).
fn squash(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for word in s.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    out
}

/// Characters of text a line shows before it cuts.
const TEXT_MAX: usize = 300;
/// Characters of a name or value shown before it cuts.
const NAME_MAX: usize = 150;

/// A text up to a fifth over its limit is shown whole: the note that says
/// what was cut is about as long as what the cut would save, and reading
/// the rest is a call more (a 168-character function signature was cut 18
/// short).
const WHOLE_WITHIN: usize = 5;

/// `s` cut to `max` characters, saying how much was left out and, given the
/// node it came from, how to read all of it.
fn clip(s: &str, max: usize, read_by: Option<u64>) -> String {
    let n = s.chars().count();
    if n <= max + max / WHOLE_WITHIN {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max).collect();
    out.push_str(&cut_note(n - max, read_by));
    out
}

fn cut_note(omitted: usize, read_by: Option<u64>) -> String {
    match read_by {
        Some(id) => format!("… (+{omitted} chars: get text {id})"),
        None => format!("… (+{omitted} chars)"),
    }
}

/// Where a search engine's redirect link goes: the page a result names,
/// which the link's own URL holds in a parameter (Bing's `/ck/a?…&u=a1` and
/// base64, Google's `/url?q=`, DuckDuckGo's `/l/?uddg=`). The tree prints
/// that, so a result is found by its site and the line is a third as long.
/// `None` for any other link, and for a parameter that is not a plain web
/// address or a path.
fn destination(url: &str) -> Option<String> {
    use base64::Engine as _;
    let rest = url.strip_prefix("https://")?;
    let (host, rest) = rest.split_once('/')?;
    let (path, query) = rest.split_once('?')?;
    let host = host.strip_prefix("www.").unwrap_or(host);
    let param = |name: &str| {
        query.split('&').find_map(|pair| pair.split_once('=').filter(|(key, _)| *key == name).map(|(_, value)| value))
    };
    let to = match (host, path) {
        ("bing.com", "ck/a") => {
            let coded = param("u")?.strip_prefix("a1")?;
            String::from_utf8(
                base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(coded.trim_end_matches('=')).ok()?,
            )
            .ok()?
        }
        ("duckduckgo.com", "l/") => crate::proxy::percent_decoded(param("uddg")?),
        (host, "url") if host.strip_prefix("google.").is_some_and(|tld| tld.len() <= 6) => {
            crate::proxy::percent_decoded(param("q").or_else(|| param("url"))?)
        }
        _ => return None,
    };
    // A web address, or (Bing's own tabs: Images, News) a path on the site.
    let named =
        to.starts_with("https://") || to.starts_with("http://") || (to.starts_with('/') && !to.starts_with("//"));
    (named && to.len() <= 2000 && !to.chars().any(|c| c.is_whitespace() || c.is_control())).then_some(to)
}

fn quote(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| format!("\"{s}\""))
}

/// `s` quoted, cut to `max` characters with the cut said outside the quotes
/// (inside, it would read as part of the name).
fn quote_clip(s: &str, max: usize) -> String {
    let n = s.chars().count();
    if n <= max + max / WHOLE_WITHIN {
        return quote(s);
    }
    let cut: String = s.chars().take(max).collect();
    format!("{}{}", quote(&cut), cut_note(n - max, None))
}

pub(crate) fn prop<'a>(node: &'a Value, name: &str) -> Option<&'a Value> {
    node.get("properties")?
        .as_array()?
        .iter()
        .find(|p| p.get("name").and_then(Value::as_str) == Some(name))
        .and_then(|p| p.get("value"))
        .and_then(|v| v.get("value"))
}

fn truthy(v: Option<&Value>) -> bool {
    match v {
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => s == "true",
        _ => false,
    }
}

/// Batch lazy fetch: given AX node ids, return the child node objects of
/// those nodes (one `Accessibility.getChildAXNodes` per id, sent together),
/// and whether any call failed. A failed call is not "no children": the
/// caller falls back to the full tree rather than print a partial one.
pub type AxFetch = Box<dyn FnMut(&[String]) -> (Vec<Value>, bool)>;

/// How many siblings' children one lazy round trip prefetches: the walk
/// visits siblings in order, so a window covers the next lines without
/// fetching the whole list (a 32000-item list is one call for its items,
/// then windows of their children).
const LAZY_WINDOW: usize = 128;

fn ax_id(node: &Node) -> &str {
    &node.id
}

fn child_ids(node: &Value) -> Vec<String> {
    node.get("childIds")
        .and_then(Value::as_array)
        .map(|ids| ids.iter().filter_map(|id| id.as_str().map(str::to_string)).collect())
        .unwrap_or_default()
}

fn backend_id(node: &Node) -> Option<u64> {
    node.backend
}

struct Tree<'a> {
    /// Node objects by AX id, in first-seen order. Nodes are addressed by
    /// index (not reference) so fetching more children mid-walk cannot
    /// invalidate a node the walk already holds. The caller's nodes are
    /// borrowed; only fetched ones are owned.
    nodes: Vec<std::borrow::Cow<'a, Node>>,
    by_id: FxMap<String, usize>,
    /// Each node's [`Made::key`] and whether its text child follows it,
    /// for the nodes a [`Source`] made (by index; none without one).
    made: Vec<(u64, bool)>,
    frame_roots: FxMap<u64, Vec<usize>>,
    frame_root_ids: FxSet<usize>,
    opts: &'a Options,
    lines: Vec<String>,
    fetch: Option<AxFetch>,
    /// Where nodes come from as the walk reaches them (see [`Source`]).
    source: Option<&'a dyn Source>,
    /// Nodes whose children the lazy fetch already asked for (a node the
    /// browser answered without is not asked again).
    fetched: FxSet<usize>,
    fetch_failed: bool,
    /// Child fetches so far, and the fetched nodes the walk has reached
    /// (see [`Options::lazy_budget`]): fetches run ahead of the walk by up
    /// to a window of siblings, so the lines per fetch are read off the
    /// fetches it has used.
    calls: usize,
    used: FxSet<usize>,
    /// The output limit was reached mid-walk: no more lines are printed.
    stopped: bool,
    /// Line indices whose node's children were cut off by the limit (the
    /// trailing ':' the full walk would have added is fixed up at the end).
    boundary: Vec<(usize, usize)>,
    /// Texts cut short so far, and the characters they left out.
    cuts: std::cell::Cell<usize>,
    cut_chars: std::cell::Cell<usize>,
    /// Refs printed so far, with the role and name they were printed under.
    refs: Vec<(u64, String, String)>,
    /// Each node's children, once looked up, while nothing is fetched (the
    /// walk asks for the same node's children many times).
    kids: Vec<Option<std::rc::Rc<[usize]>>>,
    /// The list a source fills with a node's children, kept for the next.
    made_buf: Vec<Made>,
    /// The last print's pass to reuse lines from, and what changed since
    /// (see [`render_source_reusing`]).
    reuse: Option<(&'a Pass, &'a dyn Dirty)>,
    /// The nodes this pass walked, for the next print to reuse, when it
    /// records (with the hasher their ancestors' names are kept by).
    record: Option<(Vec<Block>, &'a std::collections::hash_map::RandomState)>,
}

/// The [`Tree::made`] key of a node no source is asked about (a text
/// child, or a node of a tree given whole).
const NO_KEY: u64 = u64::MAX;

/// A node's effective children, made as the walk asks (see
/// [`Tree::kids_of`]): `seen` holds the ones made so far, in order;
/// `top` and `inner` where the expansion stands: the node's own children,
/// then those of the transparent wrappers it is inside (most need none,
/// so the walk allocates nothing for a node without children).
struct Kids {
    seen: Vec<usize>,
    top: (std::rc::Rc<[usize]>, usize),
    inner: Vec<(std::rc::Rc<[usize]>, usize)>,
}

/// The names of siblings in reach of a text (see [`Tree::walk_kids`]):
/// one per sibling made so far, none for a text, an unnamed node or one
/// out of reach behind; `named` counts the ones there are, so a text with
/// no named sibling near looks no further.
#[derive(Default)]
struct Names {
    all: Vec<Option<String>>,
    named: usize,
}

/// How many siblings on each side of a text [`Tree::walk_kids`] looks at
/// for the control it labels. Across 18 public pages, the bench's three
/// and the tests, a label's text sat at most 5 siblings from its control.
const LABEL_REACH: usize = 64;

impl<'a> Tree<'a> {
    /// [`clip`], counting the cut (or the text in full with `full_text`).
    fn clip(&self, s: &str, max: usize, read_by: Option<u64>) -> String {
        if self.opts.full_text {
            return s.to_string();
        }
        self.count_cut(s, max);
        clip(s, max, read_by)
    }

    /// [`quote_clip`], counting the cut (or quoted in full with `full_text`).
    fn quote_clip(&self, s: &str, max: usize) -> String {
        if self.opts.full_text {
            return quote(s);
        }
        self.count_cut(s, max);
        quote_clip(s, max)
    }

    fn count_cut(&self, s: &str, max: usize) {
        let n = s.chars().count();
        if n > max + max / WHOLE_WITHIN {
            self.cuts.set(self.cuts.get() + 1);
            self.cut_chars.set(self.cut_chars.get() + n - max);
        }
    }

    fn insert(&mut self, node: std::borrow::Cow<'a, Node>) -> usize {
        let id = ax_id(&node).to_string();
        if let Some(&i) = self.by_id.get(&id) {
            return i;
        }
        let i = self.nodes.len();
        self.by_id.insert(id, i);
        self.nodes.push(node);
        i
    }

    /// A node the source made, and its text child after it. A source makes
    /// each node once (it is asked for a node's children once), so nothing
    /// is looked up by id.
    fn insert_made(&mut self, made: Made) -> usize {
        let i = self.nodes.len();
        if self.made.len() < i {
            self.made.resize(i, (NO_KEY, false));
        }
        self.made.push((made.key, made.text.is_some()));
        self.nodes.push(std::borrow::Cow::Owned(made.node));
        if let Some(name) = made.text {
            self.made.push((NO_KEY, false));
            self.nodes.push(std::borrow::Cow::Owned(Node {
                role: Cow::Borrowed("StaticText"),
                name,
                ..Node::default()
            }));
        }
        i
    }

    fn children(&mut self, idx: usize) -> std::rc::Rc<[usize]> {
        if self.fetch.is_none() {
            if let Some(Some(kids)) = self.kids.get(idx) {
                return kids.clone();
            }
        }
        let kids: std::rc::Rc<[usize]> = match self.source {
            Some(source) => self.expand(source, idx).into(),
            None => self.children_uncached(idx).into(),
        };
        if self.fetch.is_none() {
            if self.kids.len() < self.nodes.len() {
                self.kids.resize(self.nodes.len(), None);
            }
            self.kids[idx] = Some(kids.clone());
        }
        kids
    }

    /// `idx`'s children from the source: the text child it came with,
    /// then the ones the source makes now, then a frame's root.
    fn expand(&mut self, source: &'a dyn Source, idx: usize) -> Vec<usize> {
        let (key, text) = self.made.get(idx).copied().unwrap_or((NO_KEY, false));
        let mut out = Vec::new();
        if text {
            out.push(idx + 1);
        }
        if key == NO_KEY {
            return out;
        }
        let mut made = std::mem::take(&mut self.made_buf);
        let frame = source.children(key, &mut made);
        out.reserve(made.len() + usize::from(frame.is_some()));
        for m in made.drain(..) {
            out.push(self.insert_made(m));
        }
        self.made_buf = made;
        if let Some(m) = frame {
            let at = self.insert_made(m);
            self.frame_root_ids.insert(at);
            out.push(at);
        }
        out
    }

    fn children_uncached(&mut self, idx: usize) -> Vec<usize> {
        let ids = self.nodes[idx].children.clone();
        if self.fetch.is_some() && ids.iter().any(|id| !self.by_id.contains_key(id)) {
            // This node plus the siblings the walk visits next, in one
            // round trip; siblings already fetched, or not yet known, wait.
            let mut todo: Vec<String> = Vec::new();
            if !self.fetched.contains(&idx) {
                todo.push(ax_id(&self.nodes[idx]).to_string());
            }
            if let Some(parent) = self.nodes[idx].parent.clone() {
                if let Some(&p) = self.by_id.get(&parent) {
                    let sibs = self.nodes[p].children.clone();
                    if let Some(pos) = sibs.iter().position(|s| s == ax_id(&self.nodes[idx])) {
                        for s in sibs.iter().skip(pos + 1).take(LAZY_WINDOW - 1) {
                            if let Some(&si) = self.by_id.get(s) {
                                if !self.fetched.contains(&si) {
                                    todo.push(s.clone());
                                }
                            }
                        }
                    }
                }
            }
            // Never more fetches than the budget allows, whatever the
            // projection: past it, one full read is the cheaper way.
            if let Some(budget) = self.opts.lazy_budget {
                if self.calls + todo.len() > budget {
                    self.give_up("its fetch budget is spent");
                    todo.clear();
                }
            }
            if !todo.is_empty() {
                let done: Vec<usize> = todo.iter().filter_map(|id| self.by_id.get(id).copied()).collect();
                if let Some(mut fetch) = self.fetch.take() {
                    let (got, failed) = fetch(&todo);
                    self.fetch = Some(fetch);
                    if failed {
                        self.fetch_failed = true;
                    }
                    self.calls += todo.len();
                    for i in done {
                        self.fetched.insert(i);
                    }
                    for n in got {
                        self.insert(std::borrow::Cow::Owned(Node::from_value(&n)));
                    }
                }
            }
        }
        if self.fetched.contains(&idx) && self.used.insert(idx) {
            self.check_budget();
        }
        let mut out: Vec<usize> = ids.iter().filter_map(|id| self.by_id.get(id).copied()).collect();
        // An <iframe>'s document lives in another frame's tree.
        if let Some(backend) = backend_id(&self.nodes[idx]) {
            if let Some(roots) = self.frame_roots.get(&backend) {
                out.extend(roots.iter().copied());
            }
        }
        out
    }

    /// On a page where each line costs many fetches (deep wrappers, wide
    /// rows), reading the whole tree at once is cheaper: once the fetches
    /// used project past the budget, give up, and the caller does that.
    fn check_budget(&mut self) {
        let Some(budget) = self.opts.lazy_budget else { return };
        let used = self.used.len();
        let projected = used * self.opts.limit / self.lines.len().max(1);
        if used >= LAZY_PROBE && projected > budget {
            let why = format!("{used} fetches for {} lines project {projected}, past {budget}", self.lines.len());
            self.give_up(&why);
        }
    }

    fn give_up(&mut self, why: &str) {
        crate::timing::log(&format!("[ax] lazy walk gives up for one full read: {why}"));
        self.fetch = None;
        self.fetch_failed = true;
        self.stopped = true;
    }

    fn role(node: &Node) -> &str {
        &node.role
    }

    fn push_line(&mut self, line: String) {
        self.lines.push(line);
        // One line past the limit: the walk stops, and the truncation step
        // still sees there was more (without it, a walk that ends exactly
        // at the limit could not tell "done" from "cut off").
        if self.opts.limit > 0 && self.lines.len() > self.opts.limit {
            self.stopped = true;
        }
    }

    /// The node's name as the agent should read it. Some engines (Lightpanda)
    /// name a table, list or `<b>` with all of its text: that is content,
    /// not a label, and as a name it would hide the very text it repeats.
    fn name(&mut self, idx: usize) -> String {
        let name = text_of(&self.nodes[idx], "name").into_owned();
        let role = Self::role(&self.nodes[idx]);
        if name.is_empty() || NAME_FROM_CONTENT.contains(&role) || INTERACTIVE.contains(&role) {
            return name;
        }
        // The name is its text when the words of the texts below it, in
        // order, are the name's words (a squashed name has one space
        // between words): `at` is where the next word must start, past the
        // end once the last one matched, `None` once one did not.
        let mut at = Some(0);
        self.descendant_texts(idx, 0, &mut |text| {
            for word in text.split_whitespace() {
                at = at
                    .filter(|&p| {
                        name.get(p..).is_some_and(|rest| rest.starts_with(word))
                            && matches!(name.as_bytes().get(p + word.len()), None | Some(b' '))
                    })
                    .map(|p| p + word.len() + 1);
            }
        });
        if at == Some(name.len() + 1) {
            return String::new();
        }
        name
    }

    /// Whether any text below `idx` has a word in it.
    fn has_descendant_text(&mut self, idx: usize) -> bool {
        let mut any = false;
        self.descendant_texts(idx, 0, &mut |text| any |= text.split_whitespace().next().is_some());
        any
    }

    /// Each text below `idx` as the page has it, in document order (to 64
    /// levels down), with nothing allocated.
    fn descendant_texts(&mut self, idx: usize, depth: usize, each: &mut dyn FnMut(&str)) {
        if depth > 64 {
            return;
        }
        for &child in self.children(idx).iter() {
            if Self::role(&self.nodes[child]) == "StaticText" {
                each(&self.nodes[child].name);
            } else {
                self.descendant_texts(child, depth + 1, each);
            }
        }
    }

    /// A wrapper the page made clickable, that holds nothing else to act on
    /// (a listener on a container is the page listening for its children),
    /// with something to tell it by: a name, text or its `#id` / `.class`.
    /// A run of blank `clickable` lines (a hidden menu's tiles) is nothing
    /// an agent can choose between.
    fn is_clickable(&mut self, idx: usize) -> bool {
        let Some(id) = backend_id(&self.nodes[idx]) else { return false };
        if !self.opts.clicks.nodes.contains(&id)
            || INTERACTIVE.contains(&Self::role(&self.nodes[idx]))
            || self.holds_actionable(idx, 0)
        {
            return false;
        }
        if !text_of(&self.nodes[idx], "name").is_empty()
            || self.opts.clicks.hints.contains_key(&id)
            || self.opts.clicks.texts.contains_key(&id)
        {
            return true;
        }
        self.has_descendant_text(idx)
    }

    fn holds_actionable(&mut self, idx: usize, depth: usize) -> bool {
        depth < 64
            && self.children(idx).iter().any(|&child| {
                INTERACTIVE.contains(&Self::role(&self.nodes[child]))
                    || backend_id(&self.nodes[child]).is_some_and(|id| self.opts.clicks.nodes.contains(&id))
                    || self.holds_actionable(child, depth + 1)
            })
    }

    /// A list item's bullet (`•`, `◦`): it says nothing the line's role
    /// does not. A number or a letter (`1.`, `b)`) is kept.
    fn is_bullet(&self, idx: usize) -> bool {
        Self::role(&self.nodes[idx]) == "ListMarker"
            && !text_of(&self.nodes[idx], "name").chars().any(char::is_alphanumeric)
    }

    fn is_transparent(&mut self, idx: usize) -> bool {
        if self.is_clickable(idx) {
            return false;
        }
        if self.nodes[idx].ignored {
            return true;
        }
        let role = Self::role(&self.nodes[idx]);
        let wrapper = WRAPPERS.contains(&role);
        if role == "RootWebArea" && !self.is_frame_root(idx) {
            return true;
        }
        wrapper && self.name(idx).is_empty() && !truthy(self.nodes[idx].prop("focusable"))
    }

    fn is_frame_root(&self, idx: usize) -> bool {
        // Child-frame documents are rendered as `- document "Title":`.
        self.frame_root_ids.contains(&idx)
    }

    /// `idx`'s children with transparent wrappers expanded in place, made
    /// as they are asked for: a page whose root flattens into every row
    /// costs the rows the walk reaches, not the page.
    fn kids_of(&mut self, idx: usize) -> Kids {
        Kids { seen: Vec::new(), top: (self.children(idx), 0), inner: Vec::new() }
    }

    /// The next of `kids`' nodes not yet in `kids.seen`, added there.
    fn pull(&mut self, kids: &mut Kids) -> Option<usize> {
        loop {
            let (list, at) = kids.inner.last_mut().unwrap_or(&mut kids.top);
            let Some(&child) = list.get(*at) else {
                kids.inner.pop()?;
                continue;
            };
            *at += 1;
            if SILENT.contains(&Self::role(&self.nodes[child])) || self.is_bullet(child) {
                continue;
            }
            if self.is_transparent(child) {
                let inner = self.children(child);
                kids.inner.push((inner, 0));
                continue;
            }
            kids.seen.push(child);
            return Some(child);
        }
    }

    /// Whether `kids` has more than `n` nodes from its first unwalked one,
    /// pulling up to that many.
    fn has_past(&mut self, kids: &mut Kids, n: usize) -> bool {
        while kids.seen.len() <= n {
            if self.pull(kids).is_none() {
                return false;
            }
        }
        true
    }

    /// Whether every effective child of `idx` is text (true for none).
    fn only_text_kids(&mut self, idx: usize) -> bool {
        let mut kids = self.kids_of(idx);
        while let Some(k) = self.pull(&mut kids) {
            if Self::role(&self.nodes[k]) != "StaticText" {
                return false;
            }
        }
        true
    }

    /// An unnamed cell or list item holds one control and only text that
    /// repeats its name (`<td><input> Email</td>`). Stops at a second
    /// control, so a large item is not read through.
    fn echoes_only(&mut self, kids: &mut Kids) -> bool {
        let mut control = None;
        let mut at = 0;
        while at < kids.seen.len() || self.pull(kids).is_some() {
            let k = kids.seen[at];
            at += 1;
            if Self::role(&self.nodes[k]) != "StaticText" {
                if control.is_some() {
                    return false;
                }
                control = Some(k);
            }
        }
        let Some(control) = control else { return false };
        let control_name = self.name(control);
        kids.seen
            .iter()
            .filter(|k| Self::role(&self.nodes[**k]) == "StaticText")
            .all(|k| text_of(&self.nodes[*k], "name").trim().trim_end_matches(':') == control_name.trim())
    }

    fn wants_ref(&mut self, idx: usize, role: &str) -> bool {
        self.opts.all_refs
            || INTERACTIVE.contains(&role)
            || truthy(self.nodes[idx].prop("focusable"))
            || self.is_clickable(idx)
    }

    fn states(node: &Node, role: &str) -> Vec<String> {
        let mut out = Vec::new();
        match node.prop("checked") {
            Some(Value::String(s)) if s == "true" => out.push("checked".into()),
            Some(Value::String(s)) if s == "mixed" => out.push("checked=mixed".into()),
            Some(Value::Bool(true)) => out.push("checked".into()),
            _ => {}
        }
        for (name, label) in [
            ("pressed", "pressed"),
            ("disabled", "disabled"),
            ("required", "required"),
            ("readonly", "readonly"),
            ("modal", "modal"),
        ] {
            if truthy(node.prop(name)) {
                out.push(label.into());
            }
        }
        if role != "option" && truthy(node.prop("selected")) {
            out.push("selected".into());
        }
        match node.prop("expanded") {
            Some(v) if truthy(Some(v)) => out.push("expanded".into()),
            Some(_) if role != "combobox" => out.push("collapsed".into()),
            _ => {}
        }
        if let Some(Value::String(s)) = node.prop("invalid") {
            if s != "false" {
                out.push("invalid".into());
            }
        }
        // A list item's level is its indentation in the tree already.
        if let Some(level) = node.prop("level").and_then(Value::as_u64).filter(|_| role != "listitem") {
            out.push(format!("level={level}"));
        }
        out
    }

    fn short_url(&self, url: &str) -> String {
        if let Some(to) = destination(url) {
            return to;
        }
        if let Some((doc, fragment)) = url.split_once('#') {
            if !self.opts.page.is_empty() && doc == self.opts.page {
                return format!("#{fragment}");
            }
        }
        if !self.opts.origin.is_empty() {
            if let Some(rest) = url.strip_prefix(&self.opts.origin) {
                if rest.starts_with('/') {
                    return rest.to_string();
                }
            }
        }
        url.to_string()
    }

    /// [`Tree::walk_node`], or the lines the last print made for the node
    /// when nothing it reads changed since and it sits as deep, under the
    /// same name (see [`render_source_reusing`]); recorded for the next
    /// print when this one records.
    fn walk(&mut self, idx: usize, depth: usize, covered: Cover<'_>) {
        if self.stopped {
            return;
        }
        let key = self.made.get(idx).map_or(NO_KEY, |m| m.0);
        let backend = backend_id(&self.nodes[idx]).filter(|_| Self::role(&self.nodes[idx]) != "StaticText");
        let (Some(backend), false, true) = (backend, key == NO_KEY, self.reuse.is_some() || self.record.is_some())
        else {
            return self.walk_node(idx, depth, covered);
        };
        let cover = covered.hash;
        if let Some((pass, dirty)) = self.reuse {
            if !dirty.must(key) && self.copy_block(pass, backend, depth, cover) {
                return;
            }
        }
        let (start, refs, cuts, cut_chars) = (self.lines.len(), self.refs.len(), self.cuts.get(), self.cut_chars.get());
        let first = self.record.as_ref().map_or(0, |(r, _)| r.len());
        self.walk_node(idx, depth, covered);
        if self.stopped {
            return;
        }
        let end = self.lines.len();
        if let Some((rec, _)) = self.record.as_mut() {
            // A node that printed nothing: a parent that then prints
            // nothing either takes its own line back, so where it stood
            // is not kept.
            let (start, end) = if end > start { (start, end) } else { (0, 0) };
            rec.push(Block {
                backend,
                start: start as u32,
                end: end as u32,
                first: first as u32,
                depth: depth as u32,
                cover,
                refs: (refs as u32, self.refs.len() as u32),
                cuts: self.cuts.get() - cuts,
                cut_chars: self.cut_chars.get() - cut_chars,
            });
        }
    }

    /// The keyed hash an ancestor's name is recorded by (0 when nothing
    /// records; names are the page's text, so never a fast unkeyed hash),
    /// made once per name (see [`Cover`]).
    fn cover_hash(&self, covered: &str) -> u64 {
        use std::hash::BuildHasher;
        self.record.as_ref().map_or(0, |(_, hasher)| hasher.hash_one(covered))
    }

    /// The lines `pass` made for the node with `backend`, appended as they
    /// were (and the refs, cuts and nodes they hold, for the next print),
    /// if it made them as deep, under the same name, and they fit under
    /// the limit (past it, the walk itself decides where to cut).
    fn copy_block(&mut self, pass: &Pass, backend: u64, depth: usize, cover: u64) -> bool {
        let Some(&at) = pass.by_backend.get(&backend) else { return false };
        let Some(b) = pass.blocks.get(at as usize).copied() else { return false };
        if b.depth as usize != depth || b.cover != cover {
            return false;
        }
        let (start, end) = (b.start as usize, b.end as usize);
        if self.opts.limit > 0 && self.lines.len() + (end - start) > self.opts.limit {
            return false;
        }
        let (line_base, ref_base) = (self.lines.len(), self.refs.len());
        self.lines.extend_from_slice(&pass.lines[start..end]);
        self.refs.extend_from_slice(&pass.refs[b.refs.0 as usize..b.refs.1 as usize]);
        self.cuts.set(self.cuts.get() + b.cuts);
        self.cut_chars.set(self.cut_chars.get() + b.cut_chars);
        if let Some((rec, _)) = self.record.as_mut() {
            let block_base = rec.len();
            let line = |x: u32| (line_base + (x - b.start) as usize) as u32;
            let r = |x: u32| (ref_base + (x - b.refs.0) as usize) as u32;
            for n in &pass.blocks[b.first as usize..=at as usize] {
                let (s, e) = if n.end > n.start { (line(n.start), line(n.end)) } else { (0, 0) };
                rec.push(Block {
                    start: s,
                    end: e,
                    first: (block_base + (n.first - b.first) as usize) as u32,
                    refs: (r(n.refs.0), r(n.refs.1)),
                    ..*n
                });
            }
        }
        true
    }

    fn walk_node(&mut self, idx: usize, depth: usize, covered: Cover<'_>) {
        if self.stopped {
            return;
        }
        let role = Self::role(&self.nodes[idx]).to_string();
        if SILENT.contains(&role.as_str()) {
            return;
        }
        if self.is_transparent(idx) {
            for &child in self.children(idx).iter() {
                if self.stopped {
                    break;
                }
                self.walk(child, depth, covered);
            }
            return;
        }
        let indent = "  ".repeat(depth);
        let name = self.name(idx);

        if role == "StaticText" {
            if name.is_empty() || (!covered.text.is_empty() && covered.text.contains(&name)) {
                return;
            }
            let read_by = backend_id(&self.nodes[idx]);
            self.push_line(format!("{indent}- text: {}", self.clip(&name, TEXT_MAX, read_by)));
            return;
        }

        // A <select>'s options go on its line. Lightpanda names a select
        // inside a <label> with the label's whole text, options included
        // ("Currency USD EUR GBP …"): those words come off the name.
        let mut options = Vec::new();
        if role == "combobox" || role == "listbox" {
            collect_options(self, idx, &mut options);
        }
        let name = without_options(name, &options);

        let clickable = self.is_clickable(idx);
        let shown_role = if self.is_frame_root(idx) {
            "document"
        } else if clickable && (WRAPPERS.contains(&role.as_str()) || self.nodes[idx].ignored) {
            "clickable"
        } else {
            role.as_str()
        };
        let mut line = format!("{indent}- {shown_role}");
        if !name.is_empty() {
            line.push(' ');
            line.push_str(&self.quote_clip(&name, NAME_MAX));
        } else if let Some(text) = backend_id(&self.nodes[idx])
            .filter(|_| clickable)
            .and_then(|id| self.opts.clicks.texts.get(&id))
            .filter(|_| !self.has_descendant_text(idx))
        {
            line.push(' ');
            line.push_str(&self.quote_clip(text, NAME_MAX));
        }
        let mut tags = Self::states(&self.nodes[idx], &role);
        if let Some(id) = backend_id(&self.nodes[idx]) {
            if self.wants_ref(idx, &role) {
                // Nothing to read it by (an icon button, an empty `<span>`
                // with a handler): say which element it is.
                if name.is_empty() && text_of(&self.nodes[idx], "value").is_empty() && !self.has_descendant_text(idx) {
                    if let Some(hint) = self.opts.clicks.hints.get(&id) {
                        line.push(' ');
                        line.push_str(hint);
                    }
                    // `aria-describedby`: a tooltip kept elsewhere.
                    let described = text_of(&self.nodes[idx], "description");
                    if !described.is_empty() && !line.contains(&quote(&described)) {
                        line.push_str(&format!(" description={}", quote_clip(&described, 60)));
                    }
                }
                tags.push(format!("ref={id}"));
                if shown_role == role && !name.is_empty() {
                    self.refs.push((id, role.clone(), name.clone()));
                }
            }
        }
        if !tags.is_empty() {
            line.push_str(&format!(" [{}]", tags.join(", ")));
        }
        // A checkbox's or radio's state is [checked]; its value attribute
        // ("on" unless set, which Lightpanda reports) reads like a state.
        let value = if CHECKABLE.contains(&role.as_str()) {
            String::new()
        } else {
            text_of(&self.nodes[idx], "value").into_owned()
        };
        if !value.is_empty() && value != name {
            line.push_str(&format!(" value={}", self.quote_clip(&value, NAME_MAX)));
        }
        if role == "link" {
            if let Some(Value::String(url)) = self.nodes[idx].prop("url") {
                if !url.is_empty() && !url.starts_with("javascript:") {
                    line.push_str(&format!(" url={}", self.short_url(url)));
                }
            }
        }

        // <select>: list the options on the combobox line, not as a subtree.
        if (role == "combobox" || role == "listbox") && !options.is_empty() {
            let shown: Vec<String> = options.iter().take(25).map(|o| quote_clip(o, 60)).collect();
            line.push_str(&format!(" options: {}", shown.join(", ")));
            if options.len() > 25 {
                line.push_str(&format!(", …(+{})", options.len() - 25));
            }
            self.push_line(line);
            return;
        }

        let mut kids = self.kids_of(idx);
        // Unnamed node holding only text: inline it (`- paragraph: …`).
        let child_cover = if name.is_empty() { covered } else { Cover { text: &name, hash: self.cover_hash(&name) } };
        let mut only_text = true;
        while only_text && self.pull(&mut kids).is_some() {
            only_text = kids.seen.last().is_some_and(|&k| Self::role(&self.nodes[k]) == "StaticText");
        }
        if only_text && !kids.seen.is_empty() {
            let text: Vec<String> = kids
                .seen
                .iter()
                .map(|k| text_of(&self.nodes[*k], "name").into_owned())
                .filter(|t| !t.is_empty() && !child_cover.text.contains(t.as_str()) && *t != value)
                .collect();
            if !text.is_empty() {
                line.push_str(&format!(": {}", self.clip(&text.join(" "), TEXT_MAX, backend_id(&self.nodes[idx]))));
            }
            self.push_line(line);
            return;
        }
        // A named wrapper around one same-named actionable child (a heading
        // holding its link): one line, name printed once.
        let one_kid = self.has_past(&mut kids, 0) && !self.has_past(&mut kids, 1);
        if one_kid && !name.is_empty() && !INTERACTIVE.contains(&role.as_str()) {
            let only = kids.seen[0];
            let only_role = Self::role(&self.nodes[only]).to_string();
            if text_of(&self.nodes[only], "name") == name
                && INTERACTIVE.contains(&only_role.as_str())
                && self.only_text_kids(only)
            {
                let inner = self.describe(only, &only_role);
                line.push_str(&format!(": {inner}"));
                self.push_line(line);
                return;
            }
        }
        // An unnamed table cell or list item around one control: one line
        // (Lightpanda leaves cells unnamed, so each checkbox in a table
        // took two lines where Chrome's tree takes one).
        if name.is_empty() && matches!(role.as_str(), "cell" | "gridcell" | "listitem") && self.echoes_only(&mut kids) {
            let only = kids.seen.iter().copied().find(|&k| Self::role(&self.nodes[k]) != "StaticText");
            let only = only.expect("echoes_only found one control");
            let only_role = Self::role(&self.nodes[only]).to_string();
            if INTERACTIVE.contains(&only_role.as_str()) && self.only_text_kids(only) {
                let only_name = self.name(only);
                let mut inner = self.describe(only, &only_role);
                if !only_name.is_empty() {
                    inner.insert_str(only_role.len(), &format!(" {}", self.quote_clip(&only_name, NAME_MAX)));
                }
                line.push_str(&format!(": {inner}"));
                self.push_line(line);
                return;
            }
        }
        let has_ref = line.contains("ref=");
        if !self.has_past(&mut kids, 0)
            && name.is_empty()
            && !has_ref
            && value.is_empty()
            && !INTERACTIVE.contains(&role.as_str())
            && role != "Iframe"
        {
            return; // an empty live region / paragraph says nothing
        }
        let at = self.lines.len();
        self.push_line(line);
        if self.stopped {
            // The limit cut inside this node's children: its line stays,
            // and the trailing ':' is fixed up once the walk unwinds.
            self.boundary.push((at, idx));
            return;
        }
        self.walk_kids(kids, depth + 1, child_cover);
        if self.lines.len() > at + 1 {
            self.lines[at].push(':');
        } else if name.is_empty() && !has_ref && value.is_empty() && !INTERACTIVE.contains(&role.as_str()) {
            self.lines.truncate(at); // all its children were redundant
        }
    }

    /// Walk sibling nodes, dropping label text that sits next to the control
    /// it names (`<label>Email <input>`): it is already the control's name.
    /// "Next to" is within [`LABEL_REACH`] siblings either way, so the walk
    /// reads that far ahead of what it prints and no further.
    fn walk_kids(&mut self, mut kids: Kids, depth: usize, cover: Cover<'_>) {
        // The siblings' names, by position. A text reads ahead for its
        // control; nothing else does.
        let mut names = Names::default();
        let mut at = 0;
        let mut run = Vec::new();
        while !self.stopped && self.names_to(&mut kids, &mut names, at) {
            let child = kids.seen[at];
            if Self::role(&self.nodes[child]) == "StaticText" {
                let t = bare(&text_of(&self.nodes[child], "name"));
                let labels = !t.is_empty() && {
                    self.names_to(&mut kids, &mut names, at + LABEL_REACH);
                    let near = &names.all[at.saturating_sub(LABEL_REACH)..];
                    names.named > 0 && near.iter().any(|n| n.as_deref() == Some(t.as_str()))
                };
                if !labels {
                    let name = self.name(child);
                    if !name.trim().is_empty() && (cover.text.is_empty() || !cover.text.contains(&name)) {
                        run.push((name, backend_id(&self.nodes[child])));
                    }
                }
            } else {
                self.text_lines(&mut run, depth);
                self.walk(child, depth, cover);
            }
            // The sibling now out of reach behind the next one.
            if let Some(gone) = at.checked_sub(LABEL_REACH) {
                names.named -= names.all[gone].take().is_some() as usize;
            }
            at += 1;
        }
        self.text_lines(&mut run, depth);
    }

    /// Fills `names` (see [`Tree::walk_kids`]) through index `to`, as far
    /// as `kids` goes; whether it got there.
    fn names_to(&mut self, kids: &mut Kids, names: &mut Names, to: usize) -> bool {
        while names.all.len() <= to {
            if kids.seen.len() <= names.all.len() && self.pull(kids).is_none() {
                return false;
            }
            let k = kids.seen[names.all.len()];
            let name = (Self::role(&self.nodes[k]) != "StaticText").then(|| {
                let mut options = Vec::new();
                if matches!(Self::role(&self.nodes[k]), "combobox" | "listbox") {
                    collect_options(self, k, &mut options);
                }
                bare(&without_options(text_of(&self.nodes[k], "name").into_owned(), &options))
            });
            let name = name.filter(|n| !n.is_empty());
            names.named += name.is_some() as usize;
            names.all.push(name);
        }
        true
    }

    /// Adjacent text, packed into `- text:` lines of up to [`TEXT_MAX`]
    /// characters: a page of `<div>`s holding a word or two each took a
    /// line per `<div>`. A text longer than that has a line of its own,
    /// cut, with the ref to read all of it by.
    fn text_lines(&mut self, run: &mut Vec<(String, Option<u64>)>, depth: usize) {
        let indent = "  ".repeat(depth);
        let mut line = String::new();
        let mut len = 0;
        for (text, read_by) in std::mem::take(run) {
            if self.stopped {
                return;
            }
            let text = text.trim();
            let n = text.chars().count();
            if !line.is_empty() && (n > TEXT_MAX || len + 1 + n > TEXT_MAX) {
                self.push_line(format!("{indent}- text: {}", std::mem::take(&mut line)));
                len = 0;
                if self.stopped {
                    return;
                }
            }
            if n > TEXT_MAX {
                self.push_line(format!("{indent}- text: {}", self.clip(text, TEXT_MAX, read_by)));
                continue;
            }
            if !line.is_empty() {
                line.push(' ');
                len += 1;
            }
            line.push_str(text);
            len += n;
        }
        if !line.is_empty() && !self.stopped {
            self.push_line(format!("{indent}- text: {line}"));
        }
    }

    /// `role [tags] url=…` for a child inlined after its same-named parent.
    fn describe(&mut self, idx: usize, role: &str) -> String {
        let mut line = role.to_string();
        let mut tags = Self::states(&self.nodes[idx], role);
        if let Some(id) = backend_id(&self.nodes[idx]) {
            if self.wants_ref(idx, role) {
                tags.push(format!("ref={id}"));
                let name = self.name(idx);
                if !name.is_empty() {
                    self.refs.push((id, role.to_string(), name));
                }
            }
        }
        if !tags.is_empty() {
            line.push_str(&format!(" [{}]", tags.join(", ")));
        }
        if role == "link" {
            if let Some(Value::String(url)) = self.nodes[idx].prop("url") {
                if !url.is_empty() && !url.starts_with("javascript:") {
                    line.push_str(&format!(" url={}", self.short_url(url)));
                }
            }
        }
        line
    }
}

/// A label's text as it names a control: `Email:` and `Email *` are `Email`.
fn bare(text: &str) -> String {
    text.trim_end_matches([':', '*', ' ']).to_string()
}

/// `name` without the option texts a `<select>`'s name can end with:
/// Lightpanda names a select inside a `<label>` with all of the label's
/// text, options included ("Currency USD EUR GBP …").
fn without_options(name: String, options: &[String]) -> String {
    let words: Vec<&str> = options.iter().map(|o| o.strip_suffix(" (selected)").unwrap_or(o).trim()).collect();
    let tail = words.join(" ");
    match name.strip_suffix(tail.as_str()) {
        Some(head) if !tail.is_empty() => head.trim_end().to_string(),
        _ => name,
    }
}

/// Roles whose state is checked or not, shown as `[checked]`.
const CHECKABLE: &[&str] = &["checkbox", "radio", "switch", "menuitemcheckbox", "menuitemradio"];

fn collect_options(tree: &mut Tree<'_>, idx: usize, out: &mut Vec<String>) {
    for &child in tree.children(idx).iter() {
        if Tree::role(&tree.nodes[child]) == "option" {
            let mut label = text_of(&tree.nodes[child], "name").into_owned();
            if truthy(tree.nodes[child].prop("selected")) {
                label.push_str(" (selected)");
            }
            out.push(label);
        } else {
            collect_options(tree, child, out);
        }
    }
}

/// Render the main-frame `nodes` (plus child `frames`) as the text tree.
pub fn render(header: &str, nodes: &[Value], frames: &[Frame], opts: &Options) -> Rendered {
    let (nodes, frames) = read_nodes(nodes, frames);
    render_nodes(header, &nodes, &frames, opts)
}

/// Chrome's JSON nodes, read as [`Node`]s.
fn read_nodes(nodes: &[Value], frames: &[Frame]) -> (Vec<Node>, Vec<Frame<Node>>) {
    let frames = frames
        .iter()
        .map(|f| Frame { owner_backend_id: f.owner_backend_id, nodes: f.nodes.iter().map(Node::from_value).collect() })
        .collect();
    (nodes.iter().map(Node::from_value).collect(), frames)
}

/// [`render`] of [`Node`]s.
pub fn render_nodes(header: &str, nodes: &[Node], frames: &[Frame<Node>], opts: &Options) -> Rendered {
    let rendered = render_inner(header, nodes, frames, opts, None, None, None).0;
    // What the cuts saved is small: the whole text costs less than the
    // agent's next call to read it.
    if !opts.full_text && rendered.cuts > 0 && rendered.text.len() + rendered.cut_chars <= FULL_TEXT_BUDGET {
        let full = Options { full_text: true, ..opts.clone() };
        return render_inner(header, nodes, frames, &full, None, None, None).0;
    }
    rendered
}

/// Nodes made as the walk reaches them, for a tree that is costly to make
/// whole (one built from a DOM snapshot): the walk stops a line past the
/// limit, so a large page costs the lines printed, not its size.
pub trait Source {
    /// The root, if there is one to print.
    fn root(&self) -> Option<Made>;
    /// The children of the node made with `key`, in order, into `kids`;
    /// then, for a frame's owner, the frame's root. The nodes' own
    /// children come when asked for.
    fn children(&self, key: u64, kids: &mut Vec<Made>) -> Option<Made>;
}

/// A node a [`Source`] makes: the key it knows the node by, the node
/// (its ids, parent and children left empty: the tree keeps them by
/// index), and the text of the text child it holds in Chrome's tree (a
/// form field's value, generated content's text), which has no children.
pub struct Made {
    pub key: u64,
    pub node: Node,
    pub text: Option<String>,
}

/// [`render_nodes`] of the tree `source` makes: the same text, made
/// only as far as the walk goes.
pub fn render_source(header: &str, source: &dyn Source, opts: &Options) -> Rendered {
    let rendered = render_inner(header, &[], &[], opts, None, Some(source), None).0;
    if !opts.full_text && rendered.cuts > 0 && rendered.text.len() + rendered.cut_chars <= FULL_TEXT_BUDGET {
        let full = Options { full_text: true, ..opts.clone() };
        return render_inner(header, &[], &[], &full, None, Some(source), None).0;
    }
    rendered
}

/// Which nodes a print after a change must make again (see
/// [`render_source_reusing`]), by [`Made::key`].
pub trait Dirty {
    /// The node changed, holds one that did, or reads something that did
    /// (a label's text, a table's kind): its line is made again and its
    /// children are looked at.
    fn must(&self, key: u64) -> bool;
}

/// What a print of a page leaves for the next print of it to reuse: each
/// pass's lines, and for each node it walked (by backend id) the lines it
/// made, how deep and under which ancestor's name.
pub struct Spans {
    /// By [`Options::full_text`]: a print can take a second pass in full.
    passes: [Option<Pass>; 2],
    hasher: std::collections::hash_map::RandomState,
    /// The options the lines were made with, but `full_text`.
    with: (bool, usize, String, String),
}

impl Spans {
    /// How many nodes each pass recorded.
    #[cfg(test)]
    pub fn recorded(&self) -> [usize; 2] {
        [0, 1].map(|k| self.passes[k].as_ref().map_or(0, |p| p.blocks.len()))
    }
}

/// One pass of a print (see [`Spans`]).
pub struct Pass {
    lines: Vec<String>,
    /// In the order the walk finished them: a node's own come right after
    /// the ones inside it (from [`Block::first`]).
    blocks: Vec<Block>,
    /// Index in `blocks` by backend id; `u32::MAX` for one walked twice.
    by_backend: FxMap<u64, u32>,
    refs: Vec<(u64, String, String)>,
}

/// The lines one node's walk made (see [`Pass`]).
#[derive(Clone, Copy)]
struct Block {
    backend: u64,
    /// The lines, `start..end` of the pass's; `0..0` for none.
    start: u32,
    end: u32,
    /// The first block made inside this one (blocks are in walk order).
    first: u32,
    depth: u32,
    /// The keyed hash of the ancestor's name the walk was given.
    cover: u64,
    refs: (u32, u32),
    cuts: usize,
    cut_chars: usize,
}

/// [`render_source`], reusing the lines the last print (`old`) made for
/// every node `old`'s [`Dirty`] says nothing changed in, when it sits as
/// deep and under the same ancestor's name, and recording what this print
/// made for the next one: a change costs the nodes it touched, not the
/// page. The same text as [`render_source`]: a debug build makes every
/// print given a last one again from scratch and stops if they differ.
pub fn render_source_reusing(
    header: &str,
    source: &dyn Source,
    opts: &Options,
    old: Option<(&Spans, &dyn Dirty)>,
) -> (Rendered, Spans) {
    let with = (opts.all_refs, opts.limit, opts.origin.clone(), opts.page.clone());
    let old = old.filter(|(spans, _)| spans.with == with && opts.root_backend_id.is_none());
    let hasher = old.map_or_else(std::collections::hash_map::RandomState::new, |(s, _)| s.hasher.clone());
    let print = |full: bool| {
        let last = old.and_then(|(s, dirty)| s.passes[usize::from(full)].as_ref().map(|p| (p, dirty)));
        opts.root_backend_id.is_none().then_some(Print { hasher: &hasher, last })
    };
    let mut passes = [None, None];
    let (mut rendered, _, pass) = render_inner(header, &[], &[], opts, None, Some(source), print(opts.full_text));
    passes[usize::from(opts.full_text)] = pass;
    if !opts.full_text && rendered.cuts > 0 && rendered.text.len() + rendered.cut_chars <= FULL_TEXT_BUDGET {
        let full = Options { full_text: true, ..opts.clone() };
        let (again, _, pass) = render_inner(header, &[], &[], &full, None, Some(source), print(true));
        rendered = again;
        passes[1] = pass;
    }
    if cfg!(debug_assertions) && old.is_some() {
        let fresh = render_source(header, source, opts);
        let same = |a: &Rendered, b: &Rendered| {
            (&a.text, a.lines, a.truncated, a.cuts, a.cut_chars, &a.refs)
                == (&b.text, b.lines, b.truncated, b.cuts, b.cut_chars, &b.refs)
        };
        assert!(
            same(&rendered, &fresh),
            "a print reusing the last one's lines differs from one made from scratch:\n--- reused\n{}\n--- fresh\n{}",
            rendered.text,
            fresh.text
        );
    }
    (rendered, Spans { passes, hasher, with })
}

/// A snapshot that would be at most this many bytes with every text in
/// full prints them in full (see [`render`]).
pub const FULL_TEXT_BUDGET: usize = 32_000;

/// Render from a lazily fetched seed: `seed` holds the root (or, for a
/// scope, the partial tree around it) and `fetch` supplies children on
/// demand, so the walk stops at the output limit instead of reading the
/// whole page. Returns whether any fetch failed: on failure the caller
/// falls back to [`render`] rather than print a partial tree. Pages under
/// the limit render byte-identical to [`render`]; over the limit, the
/// boundary line may keep a container line whose children fall past the
/// cut (the full walk would have decided it from those children).
pub fn render_lazy(header: &str, seed: &[Value], frames: &[Frame], opts: &Options, fetch: AxFetch) -> (Rendered, bool) {
    let (seed, frames) = read_nodes(seed, frames);
    let (rendered, failed, _) = render_inner(header, &seed, &frames, opts, Some(fetch), None, None);
    (rendered, failed)
}

/// The name of a node's nearest named ancestor, which texts under it that
/// repeat it are left out by, with its [`Tree::cover_hash`]: a print
/// reuses a node's lines only under the same name.
#[derive(Clone, Copy)]
struct Cover<'s> {
    text: &'s str,
    hash: u64,
}

/// A walk that records the nodes it walks for the next print (their
/// ancestors' names kept by `hasher`), reusing the last print's lines where
/// `last` lets it.
#[derive(Clone, Copy)]
struct Print<'a> {
    hasher: &'a std::collections::hash_map::RandomState,
    last: Option<(&'a Pass, &'a dyn Dirty)>,
}

fn render_inner<'a>(
    header: &str,
    nodes: &'a [Node],
    frames: &'a [Frame<Node>],
    opts: &'a Options,
    fetch: Option<AxFetch>,
    source: Option<&'a dyn Source>,
    print: Option<Print<'a>>,
) -> (Rendered, bool, Option<Pass>) {
    let mut tree = Tree {
        nodes: Vec::new(),
        by_id: FxMap::default(),
        made: Vec::new(),
        frame_roots: FxMap::default(),
        frame_root_ids: FxSet::default(),
        opts,
        lines: Vec::new(),
        fetch,
        source,
        fetched: FxSet::default(),
        fetch_failed: false,
        calls: 0,
        used: FxSet::default(),
        stopped: false,
        boundary: Vec::new(),
        cuts: std::cell::Cell::new(0),
        cut_chars: std::cell::Cell::new(0),
        refs: Vec::new(),
        kids: Vec::new(),
        made_buf: Vec::new(),
        reuse: print.and_then(|p| p.last),
        record: print.map(|p| (Vec::new(), p.hasher)),
    };
    for n in nodes.iter().chain(frames.iter().flat_map(|f| f.nodes.iter())) {
        tree.insert(std::borrow::Cow::Borrowed(n));
    }
    let source_root = source.and_then(|s| s.root()).map(|m| tree.insert_made(m));
    for f in frames {
        if let Some(root) = f.nodes.iter().find(|n| n.parent.is_none()) {
            if let Some(&root_idx) = tree.by_id.get(&root.id) {
                tree.frame_roots.entry(f.owner_backend_id).or_default().push(root_idx);
                tree.frame_root_ids.insert(root_idx);
            }
        }
    }
    if !header.is_empty() {
        tree.lines.push(header.to_string());
    }
    let start: Option<usize> = match (opts.root_backend_id, source_root) {
        (Some(backend), None) => tree.nodes.iter().position(|n| n.backend == Some(backend)),
        (Some(backend), Some(root)) => (tree.nodes[root].backend == Some(backend)).then_some(root),
        (None, Some(root)) => Some(root),
        (None, None) => tree.nodes.iter().position(|n| n.parent.is_none()),
    };
    if let Some(root) = start {
        let top = Cover { text: "", hash: tree.cover_hash("") };
        if tree.is_transparent(root) {
            let kids = tree.kids_of(root);
            tree.walk_kids(kids, 0, top);
        } else {
            tree.walk(root, 0, top);
        }
    }
    // The limit cut inside a node's children: its line stays, and it gets
    // the trailing ':' if it has children to print (in the full walk its
    // children decide that; here only the immediate children are known,
    // which is the same answer whenever any of them prints).
    let boundary = std::mem::take(&mut tree.boundary);
    for (at, idx) in boundary {
        let mut kids = tree.kids_of(idx);
        if !tree.lines[at].ends_with(':') && tree.pull(&mut kids).is_some() {
            tree.lines[at].push(':');
        }
    }
    let fetch_failed = tree.fetch_failed;
    let lazy = tree.fetch.is_some();
    let tree_stopped = tree.stopped;
    let (cuts, cut_chars) = (tree.cuts.get(), tree.cut_chars.get());
    let refs = std::mem::take(&mut tree.refs);
    let total = tree.lines.len();
    let recorded = tree.record.take().map(|(blocks, _)| blocks);
    let mut lines = tree.lines;
    let mut truncated = 0;
    if opts.limit > 0 && total > opts.limit {
        truncated = total - opts.limit;
        lines.truncate(opts.limit);
        // The walk stops a line past the limit (lazy or not), so how many
        // lines the whole tree has is not known: no count, rather than a
        // wrong one ("1 more lines" on a 3,000-line page).
        let more = if lazy || tree_stopped { "more lines".to_string() } else { format!("{truncated} more lines") };
        lines.push(format!("… {more}{CUT_TAIL}"));
    }
    // Cut text said once, at the top, with how to read it all: an agent
    // that reads on without following the cut marks misses what they hide.
    let summary = (cuts > 0).then(|| (usize::from(!header.is_empty()).min(lines.len()), cut_summary(cuts, cut_chars)));
    let text = match &summary {
        Some((at, summary)) => {
            let mut parts: Vec<&str> = lines[..*at].iter().map(String::as_str).collect();
            parts.push(summary);
            parts.extend(lines[*at..].iter().map(String::as_str));
            parts.join("\n")
        }
        None => lines.join("\n"),
    };
    let count = lines.len() + usize::from(summary.is_some());
    // The walk is kept for the next print to reuse. Where the limit cut
    // it, the nodes it was inside recorded nothing; each node it finished
    // ended before the cut, and its lines are whole.
    let pass = recorded.filter(|_| !lazy).map(|blocks| {
        let mut by_backend: FxMap<u64, u32> = FxMap::default();
        by_backend.reserve(blocks.len());
        for (i, b) in blocks.iter().enumerate() {
            by_backend.entry(b.backend).and_modify(|at| *at = u32::MAX).or_insert(i as u32);
        }
        Pass { lines, blocks, by_backend, refs: refs.clone() }
    });
    (Rendered { lines: count, text, truncated, cuts, cut_chars, refs }, fetch_failed, pass)
}

/// The line that says a snapshot cut text, and how to read it in full.
fn cut_summary(cuts: usize, chars: usize) -> String {
    let (what, them) = if cuts == 1 { ("text", "it") } else { ("texts", "one") };
    format!(
        "… {} {what} cut short here ({} chars left out): `get text <ref>` reads {them} in full, \
         `text` the whole page (`--selector <css>` a part), `ax --full-text` the tree uncut",
        thousands(cuts),
        thousands(chars)
    )
}

/// `75987` -> `75,987`.
fn thousands(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// Whether the tree has every named element `SHADOW_AX` found: the engine's
/// goes into shadow roots itself, as Lightpanda 1.0.10's does.
pub fn lists_all(tree: &str, found: &[Value]) -> bool {
    let named = |e: &Value| {
        let name = e.get("name")?.as_str().filter(|name| !name.is_empty())?;
        Some(format!("- {} {}", e.get("role")?.as_str()?, serde_json::to_string(name).ok()?))
    };
    let mut lines = found.iter().filter_map(named).peekable();
    lines.peek().is_some() && lines.all(|line| tree.contains(&line))
}

/// Lines for what [`crate::cdp::page`]'s `SHADOW_AX` found inside shadow
/// roots (and, where the engine's tree leaves them out, same-origin frames),
/// appended to the snapshot of an engine whose tree has no such nodes
/// (Lightpanda, Obscura 0.2.7): one heading per root or frame, then its
/// elements as the tree would show them, but with no refs -- the engine's
/// tree has no node to point at -- and the targeting that does reach them
/// said once.
pub fn render_shadow(found: &[Value]) -> String {
    let mut out = String::new();
    let mut host = 0;
    for e in found {
        let h = e.get("host").and_then(Value::as_u64).unwrap_or(0);
        let role = e.get("role").and_then(Value::as_str).unwrap_or("generic");
        let name = e.get("name").and_then(Value::as_str).unwrap_or("");
        if h != host {
            host = h;
            let tag = e.get("tag").and_then(Value::as_str).unwrap_or("element");
            let what = match e.get("frame").and_then(Value::as_str) {
                Some(label) => format!("document of <{tag}> {}", serde_json::to_string(label).unwrap_or_default()),
                None => format!("shadow root of <{tag}>"),
            };
            out.push_str(&format!(
                "- {what} (the engine's tree leaves it out, so no refs; target it with --text \"<name>\"):\n"
            ));
        }
        let mut line = format!("  - {role}");
        if !name.is_empty() {
            line.push_str(&format!(" {}", serde_json::to_string(name).unwrap_or_default()));
        }
        if let Some(level) = e.get("level").and_then(Value::as_u64) {
            line.push_str(&format!(" [level={level}]"));
        }
        if let Some(v) = e.get("value").and_then(Value::as_str) {
            line.push_str(&format!(" value={}", serde_json::to_string(v).unwrap_or_default()));
        }
        if let Some(c) = e.get("checked").and_then(Value::as_bool) {
            line.push_str(if c { " [checked]" } else { " [unchecked]" });
        }
        out.push_str(&line);
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn node(id: &str, parent: Option<&str>, role: &str, name: &str, kids: &[&str], backend: u64) -> Value {
        let mut n = json!({
            "nodeId": id,
            "ignored": false,
            "role": {"type": "role", "value": role},
            "name": {"type": "computedString", "value": name},
            "childIds": kids,
            "backendDOMNodeId": backend,
        });
        if let Some(p) = parent {
            n["parentId"] = json!(p);
        }
        n
    }

    #[test]
    fn a_text_is_squashed_the_same_borrowed_or_copied() {
        for t in [
            "",
            " ",
            "a",
            "a b",
            " a",
            "a ",
            "a  b",
            "a\tb",
            "a\nb",
            "a\u{a0}b",
            "a \u{2003}b",
            "\u{3000}",
            "ab cd ef",
            "é ü",
            "x\r\n",
            "  ",
        ] {
            let got = squashed(t);
            assert_eq!(got, squash(t), "{t:?}");
            assert_eq!(matches!(got, Cow::Borrowed(_)), squash(t) == t, "{t:?} borrowed only when unchanged");
        }
    }

    #[test]
    fn a_search_result_link_prints_where_it_goes() {
        let bing = "https://www.bing.com/ck/a?!&&p=9cc8JmltdHM9MTc5NDc4NzIwMA&ptn=3&ver=2&hsh=4&fclid=2c12&u=a1aHR0cHM6Ly9ub2RlanMub3JnL2VuL2Rvd25sb2Fk&ntb=1";
        assert_eq!(destination(bing).as_deref(), Some("https://nodejs.org/en/download"));
        assert_eq!(
            destination(
                "https://duckduckgo.com/l/?uddg=https%3A%2F%2Fnodejs.org%2Fen%2Fabout%2Fprevious%2Dreleases&rut=0f"
            )
            .as_deref(),
            Some("https://nodejs.org/en/about/previous-releases")
        );
        assert_eq!(
            destination("https://www.google.com/url?sa=t&q=https://nodejs.org/&usg=x").as_deref(),
            Some("https://nodejs.org/")
        );
        let tab = "https://www.bing.com/ck/a?!&&p=f714&u=a1L2ltYWdlcy9zZWFyY2g_cT1ub2RlLmpzK2N1cnJlbnQrTFRTK3ZlcnNpb24mRk9STT1IRFJTQzI&ntb=1";
        assert_eq!(destination(tab).as_deref(), Some("/images/search?q=node.js+current+LTS+version&FORM=HDRSC2"));
        // Not a redirect link, or not a plain web address inside: as it is.
        for url in [
            "https://www.bing.com/search?q=u&u=a1aHR0cHM6Ly9ub2RlanMub3Jn",
            "https://example.com/ck/a?u=a1aHR0cHM6Ly9ub2RlanMub3Jn",
            "https://www.bing.com/ck/a?u=a1amF2YXNjcmlwdDphbGVydCgxKQ",
            "https://www.bing.com/ck/a?u=a1aHR0cHM6Ly9hLmIvIGM",
            "https://www.bing.com/ck/a?u=a1!!",
            "https://www.bing.com/ck/a?u=a1Ly9ldmlsLmV4YW1wbGUv",
            "https://www.google.com/url?q=javascript:alert(1)",
            "https://www.google.com/search?q=https://nodejs.org/",
            "http://www.bing.com/ck/a",
        ] {
            assert_eq!(destination(url), None, "{url}");
        }
    }
    #[test]
    fn a_link_to_a_fragment_of_the_page_prints_the_fragment() {
        let link = |id: &str, name: &str, url: &str| {
            let mut n = node(id, Some("1"), "link", name, &[], id.parse().unwrap());
            n["properties"] = json!([{ "name": "url", "value": { "type": "string", "value": url } }]);
            n
        };
        let nodes = vec![
            node("1", None, "RootWebArea", "Todos", &["2", "3", "4", "5", "6"], 1),
            link("2", "Active", "http://x.test/todo?v=1#/active"),
            link("3", "Top", "http://x.test/todo?v=1#"),
            link("4", "Other page", "http://x.test/todo#/active"),
            link("5", "Done", "http://x.test/done"),
            link("6", "Elsewhere", "https://y.test/todo?v=1#/active"),
        ];
        let (origin, page) = origin_and_page("http://x.test/todo?v=1#/completed");
        assert_eq!((origin.as_str(), page.as_str()), ("http://x.test", "http://x.test/todo?v=1"));
        let out = render("page \"Todos\"", &nodes, &[], &Options { origin, page, ..Options::default() });
        assert_eq!(
            out.text,
            "page \"Todos\"\n- link \"Active\" [ref=2] url=#/active\n- link \"Top\" [ref=3] url=#\n\
             - link \"Other page\" [ref=4] url=/todo#/active\n- link \"Done\" [ref=5] url=/done\n\
             - link \"Elsewhere\" [ref=6] url=https://y.test/todo?v=1#/active"
        );
    }

    #[test]
    fn renders_nested_tree_with_refs_on_actionable_nodes_only() {
        let nodes = vec![
            node("1", None, "RootWebArea", "Shop", &["2"], 1),
            node("2", Some("1"), "generic", "", &["3", "6"], 2),
            node("3", Some("2"), "heading", "Widget", &["4"], 3),
            node("4", Some("3"), "StaticText", "Widget", &[], 4),
            node("6", Some("2"), "button", "Add to cart", &["7"], 6),
            node("7", Some("6"), "StaticText", "Add to cart", &[], 7),
        ];
        let out = render("page \"Shop\"", &nodes, &[], &Options::default());
        assert_eq!(out.text, "page \"Shop\"\n- heading \"Widget\"\n- button \"Add to cart\" [ref=6]");
    }

    #[test]
    fn what_the_page_made_clickable_gets_a_ref_and_a_container_does_not() {
        let nodes = vec![
            node("1", None, "RootWebArea", "Inbox", &["2"], 1),
            // #app listens for its children's clicks: not a control itself.
            node("2", Some("1"), "generic", "", &["3", "6", "7"], 2),
            node("3", Some("2"), "generic", "", &["4", "5"], 3),
            node("4", Some("3"), "StaticText", "Gilli", &[], 4),
            node("5", Some("3"), "StaticText", "Quam.", &[], 5),
            node("6", Some("2"), "generic", "", &[], 6),
            node("7", Some("2"), "button", "", &[], 7),
        ];
        let clicks = Clickables {
            nodes: [2, 3, 6].into_iter().collect(),
            hints: [(2, "#app".to_string()), (6, "#send-forward".to_string()), (7, "#button-1".to_string())]
                .into_iter()
                .collect(),
            ..Clickables::default()
        };
        let out = render("page \"Inbox\"", &nodes, &[], &Options { clicks, ..Options::default() });
        assert_eq!(
            out.text,
            "page \"Inbox\"\n- clickable [ref=3]: Gilli Quam.\n- clickable #send-forward [ref=6]\n- button #button-1 [ref=7]"
        );
        // Without them, the row is bare text and the icon is not there.
        let out = render("", &nodes, &[], &Options::default());
        assert_eq!(out.text, "- text: Gilli Quam.\n- button [ref=7]");
    }

    /// A name that only repeats the text below it (Lightpanda names a list
    /// with all of its text) is not printed; a name that differs in any word
    /// is. Words, not spacing, decide.
    #[test]
    fn a_name_that_repeats_its_text_word_for_word_is_left_out() {
        let printed = |name: &str, texts: &[&str]| {
            let mut nodes = vec![node("1", None, "RootWebArea", "", &["2"], 1)];
            let ids: Vec<String> = (0..texts.len()).map(|i| format!("{}", 10 + i)).collect();
            let kids: Vec<&str> = ids.iter().map(String::as_str).collect();
            // The texts sit one wrapper down: the name's text is read through it.
            nodes.push(node("2", Some("1"), "list", name, &["3"], 2));
            nodes.push(node("3", Some("2"), "generic", "", &kids, 3));
            for (i, t) in texts.iter().enumerate() {
                nodes.push(node(&ids[i], Some("3"), "StaticText", t, &[], 10 + i as u64));
            }
            render("", &nodes, &[], &Options::default()).text.lines().next().unwrap_or("").to_string()
        };
        for (name, texts, kept) in [
            ("Hello world", &["Hello", "  world "][..], false),
            ("Hello world", &["Hello world"][..], false),
            ("Hello world", &["Hello", "", " ", "world"][..], false),
            ("Hello world", &["Hello world!"][..], true),
            ("Hello", &["Hello", "world"][..], true),
            ("Hello world", &["Hello"][..], true),
            ("ab", &["a", "b"][..], true),
            ("a b", &["ab"][..], true),
            ("Hel lo", &["Hello"][..], true),
            ("Hello", &[" "][..], true),
            ("Hello", &[][..], true),
        ] {
            let line = printed(name, texts);
            assert_eq!(line.contains(&format!("\"{name}\"")), kept, "{name:?} over {texts:?}: {line}");
        }
    }

    /// An element the page made clickable is told by its text; blank text
    /// is none: the hint is printed, and a container with only blank text
    /// and nothing else to tell it by is no clickable line at all.
    #[test]
    fn blank_text_does_not_tell_a_clickable_element() {
        let nodes = vec![
            node("1", None, "RootWebArea", "", &["2", "4", "6", "8"], 1),
            node("2", Some("1"), "generic", "", &["3"], 2),
            node("3", Some("2"), "StaticText", "   ", &[], 3),
            node("4", Some("1"), "generic", "", &["5"], 4),
            node("5", Some("4"), "StaticText", "Go", &[], 5),
            node("6", Some("1"), "generic", "", &["7"], 6),
            node("7", Some("6"), "StaticText", " \n ", &[], 7),
            node("8", Some("1"), "generic", "", &["9"], 8),
            node("9", Some("8"), "StaticText", "Stop", &[], 9),
        ];
        let clicks = Clickables {
            nodes: [2, 4, 6, 8].into_iter().collect(),
            hints: [(2, "#blank".to_string()), (4, "#worded".to_string())].into_iter().collect(),
            ..Clickables::default()
        };
        let out = render("", &nodes, &[], &Options { clicks, ..Options::default() });
        assert_eq!(out.text, "- clickable #blank [ref=2]\n- clickable [ref=4]: Go\n- clickable [ref=8]: Stop");
    }

    /// Text in sibling `<div>`s shares lines of up to 300 characters; a
    /// control between runs ends one.
    #[test]
    fn adjacent_text_shares_lines() {
        let mut nodes = vec![node("1", None, "RootWebArea", "", &[], 1)];
        let mut kids = Vec::new();
        for i in 0..100 {
            let (div, text) = (format!("d{i}"), format!("t{i}"));
            nodes.push(node(&div, Some("1"), "generic", "", &[&text], 10 + 2 * i));
            nodes.push(node(&text, Some(&div), "StaticText", "cell", &[], 11 + 2 * i));
            kids.push(div);
            if i == 49 {
                nodes.push(node("b", Some("1"), "button", "Next", &[], 500));
                kids.push("b".into());
            }
        }
        let ids: Vec<&str> = kids.iter().map(String::as_str).collect();
        nodes[0] = node("1", None, "RootWebArea", "", &ids, 1);
        let out = render("", &nodes, &[], &Options::default());
        let lines: Vec<&str> = out.text.lines().collect();
        // 50 "cell"s are 249 characters: one line each side of the button.
        assert_eq!(lines.len(), 3, "{}", out.text);
        assert_eq!(lines[0], format!("- text: {}", vec!["cell"; 50].join(" ")));
        assert_eq!(lines[1], "- button \"Next\" [ref=500]");
        // Past 300 characters a run takes another line, never cutting a text.
        let long: Vec<Value> = (0..80)
            .flat_map(|i| {
                let (div, text) = (format!("d{i}"), format!("t{i}"));
                [
                    node(&div, Some("1"), "generic", "", &[&text], 10 + 2 * i),
                    node(&text, Some(&div), "StaticText", "words", &[], 11 + 2 * i),
                ]
            })
            .collect();
        let ids: Vec<String> = (0..80).map(|i| format!("d{i}")).collect();
        let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
        let mut all = vec![node("1", None, "RootWebArea", "", &ids, 1)];
        all.extend(long);
        let out = render("", &all, &[], &Options::default());
        let lines: Vec<&str> = out.text.lines().collect();
        assert_eq!(lines.len(), 2, "{}", out.text);
        assert!(lines.iter().all(|l| l.len() <= "- text: ".len() + TEXT_MAX && !l.contains('…')), "{}", out.text);
        assert_eq!(out.text.matches("words").count(), 80);
    }

    /// A cut says how much it left out and how to read the rest; a name's
    /// cut is said outside its quotes.
    #[test]
    fn a_cut_says_what_it_left_out() {
        // Over the full-text budget: the texts are cut, each says what it
        // left out, and a line at the top says it once for the snapshot.
        let long = "x".repeat(20_000);
        let name = "n".repeat(200);
        let nodes = vec![
            node("1", None, "RootWebArea", "", &["2", "3", "5"], 1),
            node("2", Some("1"), "StaticText", &long, &[], 2),
            node("3", Some("1"), "paragraph", "", &["4"], 3),
            node("4", Some("3"), "StaticText", &long, &[], 4),
            node("5", Some("1"), "link", &name, &[], 5),
        ];
        let out = render("page \"Terms\" http://x.test/", &nodes, &[], &Options::default());
        let lines: Vec<&str> = out.text.lines().collect();
        assert_eq!(lines[0], "page \"Terms\" http://x.test/");
        assert_eq!(
            lines[1],
            "… 3 texts cut short here (39,450 chars left out): `get text <ref>` reads one in full, \
             `text` the whole page (`--selector <css>` a part), `ax --full-text` the tree uncut"
        );
        assert_eq!(lines[2], format!("- text: {}… (+19700 chars: get text 2)", "x".repeat(300)));
        assert_eq!(lines[3], format!("- paragraph: {}… (+19700 chars: get text 3)", "x".repeat(300)));
        assert_eq!(lines[4], format!("- link \"{}\"… (+50 chars) [ref=5]", "n".repeat(150)));
        assert_eq!((out.cuts, out.cut_chars), (3, 39_450));

        // --full-text: nothing cut, no summary line.
        let full = render("", &nodes, &[], &Options { full_text: true, ..Options::default() });
        assert_eq!(full.cuts, 0);
        assert!(full.text.starts_with(&format!("- text: {long}\n")), "{}", &full.text[..80]);
        assert!(full.text.contains(&format!("- link \"{name}\" [ref=5]")));
    }

    /// A page whose texts in full fit the budget prints them in full: the
    /// cuts would save less than the agent's next call costs.
    #[test]
    fn texts_in_full_when_they_fit_the_budget() {
        let long = "y".repeat(1000);
        let nodes = vec![
            node("1", None, "RootWebArea", "", &["2"], 1),
            node("2", Some("1"), "paragraph", "", &["3"], 2),
            node("3", Some("2"), "StaticText", &long, &[], 3),
        ];
        let out = render("", &nodes, &[], &Options::default());
        assert_eq!(out.text, format!("- paragraph: {long}"));
        assert_eq!(out.cuts, 0);
        assert_eq!(thousands(0), "0");
        assert_eq!(thousands(999), "999");
        assert_eq!(thousands(1_234_567), "1,234,567");
    }

    #[test]
    fn inlines_text_only_children_and_limits_output() {
        let nodes = vec![
            node("1", None, "RootWebArea", "", &["2", "4"], 1),
            node("2", Some("1"), "paragraph", "", &["3"], 2),
            node("3", Some("2"), "StaticText", "Returns accepted for 30 days.", &[], 3),
            node("4", Some("1"), "paragraph", "", &["5"], 4),
            node("5", Some("4"), "StaticText", "Second", &[], 5),
        ];
        let out = render("", &nodes, &[], &Options::default());
        assert_eq!(out.text, "- paragraph: Returns accepted for 30 days.\n- paragraph: Second");
        let out = render("", &nodes, &[], &Options { limit: 1, ..Options::default() });
        assert_eq!(out.truncated, 1);
        assert!(out.text.starts_with("- paragraph: Returns"));
        // The walk stops a line past the limit, so the count would be wrong
        // on a longer tree: none is given.
        assert!(
            out.text.ends_with("… more lines (scope with `ax --selector <css>`, or raise `--limit`)"),
            "{}",
            out.text
        );
    }

    #[test]
    fn splices_iframe_documents_and_lists_select_options() {
        let mut combo = node("4", Some("1"), "combobox", "Color", &["5"], 4);
        combo["value"] = json!({"type": "string", "value": "Blue"});
        let mut blue = node("7", Some("5"), "option", "Blue", &[], 7);
        blue["properties"] = json!([{"name": "selected", "value": {"type": "boolean", "value": true}}]);
        let nodes = vec![
            node("1", None, "RootWebArea", "Outer", &["2", "4"], 1),
            node("2", Some("1"), "Iframe", "Pay", &[], 14),
            combo,
            node("5", Some("4"), "MenuListPopup", "", &["6", "7"], 5),
            node("6", Some("5"), "option", "Red", &[], 6),
            blue,
        ];
        let mut inner = node("70", None, "RootWebArea", "Card form", &["71"], 70);
        inner["frameId"] = json!("F2");
        let frames = vec![Frame {
            owner_backend_id: 14,
            nodes: vec![inner, node("71", Some("70"), "button", "Pay now", &[], 71)],
        }];
        let out = render("", &nodes, &frames, &Options::default());
        assert_eq!(
            out.text,
            "- Iframe \"Pay\":\n  - document \"Card form\":\n    - button \"Pay now\" [ref=71]\n\
             - combobox \"Color\" [ref=4] value=\"Blue\" options: \"Red\", \"Blue (selected)\""
        );
    }

    /// An engine that ignores `frameId` answers for a frame with the tree of
    /// the page around it, the frame's own `<iframe>` included.
    #[test]
    fn a_frame_answered_with_its_parents_tree_is_told_apart() {
        let page =
            vec![node("1", None, "RootWebArea", "Outer", &["2"], 0), node("2", Some("1"), "Iframe", "Pay", &[], 14)];
        assert!(Frame { owner_backend_id: 14, nodes: page }.is_a_parents());
        // Its own document, with an iframe of its own in it.
        let own = vec![
            node("70", None, "RootWebArea", "Card form", &["71"], 70),
            node("71", Some("70"), "Iframe", "Bank", &[], 71),
        ];
        assert!(!Frame { owner_backend_id: 14, nodes: own }.is_a_parents());
        assert!(!Frame { owner_backend_id: 14, nodes: Vec::new() }.is_a_parents());
    }

    /// What Lightpanda's tree says about a form, rendered as Chrome's reads:
    /// a select named with its label's whole text (options included) and
    /// the label text beside it, a checkbox with the default value "on",
    /// and an unnamed table cell around one checkbox and its label text.
    #[test]
    fn lightpanda_form_quirks_render_as_chrome_reads() {
        let mut combo = node("4", Some("2"), "combobox", "Currency USD EUR", &["5"], 4);
        combo["value"] = json!({"type": "string", "value": "USD"});
        let mut usd = node("6", Some("5"), "option", "USD", &[], 6);
        usd["properties"] = json!([{"name": "selected", "value": {"type": "boolean", "value": true}}]);
        let mut cb = node("9", Some("8"), "checkbox", "Email alerts for Drive", &[], 9);
        cb["value"] = json!({"type": "string", "value": "on"});
        let nodes = vec![
            node("1", None, "RootWebArea", "Prefs", &["2", "8"], 1),
            node("2", Some("1"), "group", "", &["3", "4"], 2),
            node("3", Some("2"), "StaticText", "Currency", &[], 3),
            combo,
            node("5", Some("4"), "MenuListPopup", "", &["6", "7"], 5),
            usd,
            node("7", Some("5"), "option", "EUR", &[], 7),
            node("8", Some("1"), "cell", "", &["9", "10"], 8),
            cb,
            node("10", Some("8"), "StaticText", "Email alerts for Drive", &[], 10),
        ];
        let out = render("", &nodes, &[], &Options::default());
        assert_eq!(
            out.text,
            "- group:\n  - combobox \"Currency\" [ref=4] value=\"USD\" options: \"USD (selected)\", \"EUR\"\n\
             - cell: checkbox \"Email alerts for Drive\" [ref=9]"
        );
    }

    #[test]
    fn shadow_content_renders_under_its_root_without_refs() {
        let found = vec![
            json!({"host": 1, "tag": "acme-coupon", "role": "textbox", "name": "Coupon code", "value": "SAVE10"}),
            json!({"host": 1, "tag": "acme-coupon", "role": "button", "name": "Apply coupon"}),
            json!({"host": 2, "tag": "x-prefs", "role": "checkbox", "name": "Email me", "checked": false}),
            json!({"host": 2, "tag": "x-prefs", "role": "heading", "name": "Prefs", "level": 3}),
        ];
        let text = render_shadow(&found);
        assert_eq!(text.matches("- shadow root of <").count(), 2, "{text}");
        assert!(text.contains("<acme-coupon>"), "{text}");
        assert!(text.contains("  - textbox \"Coupon code\" value=\"SAVE10\"\n"), "{text}");
        assert!(text.contains("  - checkbox \"Email me\" [unchecked]\n"), "{text}");
        assert!(text.contains("  - heading \"Prefs\" [level=3]\n"), "{text}");
        assert!(!text.contains("[ref="), "{text}");
        assert_eq!(render_shadow(&[]), "");
        // A same-origin frame's document, where the engine's tree has none.
        let found = vec![
            json!({"host": 1, "tag": "iframe", "frame": "Support request form", "role": "textbox", "name": "Message"}),
            json!({"host": 1, "tag": "iframe", "frame": "Support request form", "role": "radio", "name": "High", "checked": true}),
        ];
        let text = render_shadow(&found);
        assert!(text.starts_with("- document of <iframe> \"Support request form\" ("), "{text}");
        assert!(text.contains("  - textbox \"Message\"\n"), "{text}");
        assert!(text.contains("  - radio \"High\" [checked]\n"), "{text}");
    }

    /// A lazy fetch over a map from parent id to child objects.
    fn lazy_fetch(all: Vec<Value>) -> (AxFetch, std::rc::Rc<std::cell::Cell<usize>>) {
        let by_parent: std::collections::HashMap<String, Vec<Value>> = {
            let mut m: std::collections::HashMap<String, Vec<Value>> = std::collections::HashMap::new();
            for n in &all {
                if let Some(p) = n.get("parentId").and_then(Value::as_str) {
                    m.entry(p.to_string()).or_default().push(n.clone());
                }
            }
            m
        };
        let calls = std::rc::Rc::new(std::cell::Cell::new(0));
        let calls_in = calls.clone();
        let fetch: AxFetch = Box::new(move |parents: &[String]| {
            calls_in.set(calls_in.get() + 1);
            let mut out = Vec::new();
            for p in parents {
                if let Some(kids) = by_parent.get(p) {
                    out.extend(kids.iter().cloned());
                }
            }
            (out, false)
        });
        (fetch, calls)
    }

    #[test]
    fn lazy_render_matches_full_render_under_the_limit() {
        let nodes = vec![
            node("1", None, "RootWebArea", "Shop", &["2"], 1),
            node("2", Some("1"), "generic", "", &["3", "6"], 2),
            node("3", Some("2"), "heading", "Widget", &["4"], 3),
            node("4", Some("3"), "StaticText", "Widget", &[], 4),
            node("6", Some("2"), "button", "Add to cart", &["7"], 6),
            node("7", Some("6"), "StaticText", "Add to cart", &[], 7),
        ];
        let full = render("page \"Shop\"", &nodes, &[], &Options::default());
        let (fetch, _) = lazy_fetch(nodes.clone());
        let (lazy, failed) = render_lazy("page \"Shop\"", &nodes[..1], &[], &Options::default(), fetch);
        assert!(!failed);
        assert_eq!(lazy.text, full.text, "lazy must match full under the limit");
    }

    #[test]
    fn lazy_render_stops_fetching_past_the_limit() {
        let item_ids: Vec<String> = (0..300).map(|i| format!("item{i}")).collect();
        let item_refs: Vec<&str> = item_ids.iter().map(String::as_str).collect();
        let mut nodes =
            vec![node("1", None, "RootWebArea", "Big", &["2"], 1), node("2", Some("1"), "list", "", &item_refs, 2)];
        for i in 0..300 {
            nodes.push(node(
                Box::leak(format!("item{i}").into_boxed_str()),
                Some("2"),
                "listitem",
                "",
                &[Box::leak(format!("text{i}").into_boxed_str())],
                100 + i as u64,
            ));
            nodes.push(node(
                Box::leak(format!("text{i}").into_boxed_str()),
                Some(Box::leak(format!("item{i}").into_boxed_str())),
                "StaticText",
                &format!("Item {i}"),
                &[],
                1000 + i as u64,
            ));
        }
        let opts = Options { limit: 5, ..Options::default() };
        let full = render("", &nodes, &[], &opts);
        let (fetch, calls) = lazy_fetch(nodes.clone());
        let (lazy, failed) = render_lazy("", &nodes[..1], &[], &opts, fetch);
        assert!(!failed);
        // Same kept lines as the full walk; only the truncation count is
        // unknowable without reading the whole page.
        let full_kept: Vec<&str> = full.text.lines().take(5).collect();
        let lazy_kept: Vec<&str> = lazy.text.lines().take(5).collect();
        assert_eq!(lazy_kept, full_kept);
        assert!(lazy.text.contains("more lines"));
        // One call for the list's items, then windows of item children:
        // far fewer than one call per item.
        assert!(calls.get() < 20, "fetch batches: {} calls", calls.get());
    }

    /// A [`Source`] over `nodes` that counts the children it is asked for.
    struct Counted {
        nodes: Vec<Node>,
        asked: std::cell::Cell<usize>,
    }

    impl Source for Counted {
        fn root(&self) -> Option<Made> {
            self.nodes.iter().position(|n| n.parent.is_none()).map(|i| self.made(i))
        }
        fn children(&self, key: u64, kids: &mut Vec<Made>) -> Option<Made> {
            self.asked.set(self.asked.get() + 1);
            let id = &self.nodes[key as usize].id;
            kids.extend(
                (0..self.nodes.len()).filter(|&i| self.nodes[i].parent.as_ref() == Some(id)).map(|i| self.made(i)),
            );
            None
        }
    }

    impl Counted {
        fn made(&self, i: usize) -> Made {
            Made { key: i as u64, node: self.nodes[i].clone(), text: None }
        }
    }

    /// The page root, a transparent wrapper, and `rows` in it: each an
    /// unnamed `<div>` around a paragraph's text, so the root's children
    /// flatten through every row.
    fn flat_rows(rows: usize) -> Vec<Value> {
        let row_ids: Vec<String> = (0..rows).map(|i| format!("r{i}")).collect();
        let row_refs: Vec<&str> = row_ids.iter().map(String::as_str).collect();
        let mut nodes =
            vec![node("1", None, "RootWebArea", "Rows", &["2"], 1), node("2", Some("1"), "generic", "", &row_refs, 2)];
        for i in 0..rows {
            let (row, p, t) = (format!("r{i}"), format!("p{i}"), format!("t{i}"));
            nodes.push(node(&row, Some("2"), "generic", "", &[p.as_str()], 10 + 3 * i as u64));
            nodes.push(node(&p, Some(row.as_str()), "paragraph", "", &[t.as_str()], 11 + 3 * i as u64));
            nodes.push(node(&t, Some(p.as_str()), "StaticText", &format!("row {i}"), &[], 12 + 3 * i as u64));
        }
        nodes
    }

    #[test]
    fn a_page_flattened_into_its_rows_is_read_as_far_as_the_limit() {
        let nodes = flat_rows(5000);
        let opts = Options { limit: 20, ..Options::default() };
        let eager = render("", &nodes, &[], &opts);
        let source = Counted { nodes: nodes.iter().map(Node::from_value).collect(), asked: Default::default() };
        let lazy = render_source("", &source, &opts);
        assert_eq!(lazy.text, eager.text);
        assert!(lazy.text.starts_with("- paragraph: row 0\n- paragraph: row 1\n"), "{}", lazy.text);
        // The rows printed, and the label reach past them: not all 5,000.
        let asked = source.asked.get();
        assert!(asked < 2 * (20 + LABEL_REACH) + 10, "{asked} nodes' children read for 20 lines");
    }

    #[test]
    fn label_text_is_dropped_beside_its_control_and_kept_far_from_it() {
        // Root > wrapper: "Email", the field it labels, buttons, and the
        // same word again past the label reach.
        let far = LABEL_REACH + 5;
        let mut ids: Vec<String> = vec!["near".into(), "field".into()];
        ids.extend((0..far).map(|i| format!("b{i}")));
        ids.push("far".into());
        let refs: Vec<&str> = ids.iter().map(String::as_str).collect();
        let mut nodes =
            vec![node("1", None, "RootWebArea", "Form", &["2"], 1), node("2", Some("1"), "generic", "", &refs, 2)];
        nodes.push(node("near", Some("2"), "StaticText", "Email:", &[], 3));
        nodes.push(node("field", Some("2"), "textbox", "Email", &[], 4));
        for i in 0..far {
            nodes.push(node(&format!("b{i}"), Some("2"), "button", &format!("Go {i}"), &[], 100 + i as u64));
        }
        nodes.push(node("far", Some("2"), "StaticText", "Email", &[], 5));
        let text = render("", &nodes, &[], &Options::default()).text;
        assert!(text.starts_with("- textbox \"Email\" [ref=4]\n"), "{text}");
        assert!(
            text.ends_with(&format!("- button \"Go {}\" [ref={}]\n- text: Email", far - 1, 100 + far - 1)),
            "{text}"
        );
        assert_eq!(text.matches("- text: Email").count(), 1, "{text}");
    }

    #[test]
    fn lazy_render_reports_a_failed_fetch() {
        let nodes = [node("1", None, "RootWebArea", "Shop", &["2"], 1), node("2", Some("1"), "button", "Buy", &[], 2)];
        let fetch: AxFetch = Box::new(|_| (Vec::new(), true));
        let (_, failed) = render_lazy("", &nodes[..1], &[], &Options::default(), fetch);
        assert!(failed);
    }
}
