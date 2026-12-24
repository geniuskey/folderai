//! Search queries in the syntax of Everything (voidtools). Space means AND,
//! `|` means OR and binds tighter, `!` negates, `< >` groups and quotes keep
//! text as it is. `case:`, `ww:`, `path:`, `regex:` and the like change the
//! term or group after them, and `key:value` terms such as `ext:`, `size:` or
//! `dm:` check more than the name. Terms that are not understood are words.
//! `tag:`, `memo:`, `recent:`, `about:` and `git:changed` terms check the items that
//! `Query::with_sets` gives.

use crate::nlsearch::{self, Day};
use crate::scan::Kind;
use crate::search::lower;
use regex::{Regex, RegexBuilder};
use std::cell::{Cell, OnceCell};
use std::collections::{HashMap, HashSet};
use std::iter::Peekable;
use std::path::{Component, Path, PathBuf, MAIN_SEPARATOR, MAIN_SEPARATOR_STR};
use std::time::{SystemTime, UNIX_EPOCH};

/// Deeper groups are read as if they were not there.
const MAX_DEPTH: usize = 32;
const MAX_REGEX: usize = 1 << 20;
const KB: i64 = 1 << 10;
const MB: i64 = 1 << 20;

/// What a query is checked against.
pub struct Item<'a> {
    /// Original case, file name only.
    pub name: &'a str,
    /// `crate::search::lower(name)`.
    pub lower: &'a str,
    pub kind: Kind,
    /// None for folders, or when not known.
    pub size: Option<u64>,
    pub modified_ms: Option<i64>,
    pub created_ms: Option<i64>,
    /// Windows `FILE_ATTRIBUTE_*` bits, 0 when not known.
    pub attributes: u32,
    /// The full path. Building it costs, so it is asked for only when a term
    /// needs it.
    pub path: &'a dyn Fn() -> PathBuf,
}

pub struct Query {
    /// Nothing to check.
    root: Option<Node>,
}

impl Query {
    /// Relative dates count from today in the local time zone.
    pub fn parse(text: &str) -> Self {
        Self::parse_on(text, local_today())
    }

    pub fn parse_on(text: &str, today: Day) -> Self {
        let mut parser = Parser { tokens: tokens(text).into_iter().peekable(), today };
        Self { root: combine(parser.all(Mods::default(), 0), Node::All) }
    }

    pub fn is_empty(&self) -> bool {
        self.root.is_none()
    }

    /// The sets that `tag:`, `recent:` and `about:` terms ask for.
    pub fn sets(&self) -> Vec<Set> {
        fn collect(node: &Node, sets: &mut Vec<Set>) {
            match node {
                Node::All(nodes) | Node::Any(nodes) => nodes.iter().for_each(|n| collect(n, sets)),
                Node::Not(node) => collect(node, sets),
                Node::Leaf(Leaf::In(set, _)) if !sets.contains(set) => sets.push(set.clone()),
                Node::Leaf(_) => {}
            }
        }
        let mut sets = Vec::new();
        if let Some(root) = &self.root {
            collect(root, &mut sets);
        }
        sets
    }

    /// Gives `tag:`, `recent:` and `about:` terms the items in each set. Until then,
    /// they match nothing.
    pub fn with_sets(mut self, items: &HashMap<Set, Vec<PathBuf>>) -> Self {
        fn fill(node: &mut Node, items: &HashMap<Set, Vec<PathBuf>>) {
            match node {
                Node::All(nodes) | Node::Any(nodes) => nodes.iter_mut().for_each(|n| fill(n, items)),
                Node::Not(node) => fill(node, items),
                Node::Leaf(Leaf::In(set, found)) => {
                    *found = items.get(set).into_iter().flatten().map(|p| Place::of(p).lower).collect();
                }
                Node::Leaf(_) => {}
            }
        }
        if let Some(root) = &mut self.root {
            fill(root, items);
        }
        self
    }

    /// A set that every match is in, so that only its items need checking.
    pub fn required_set(&self) -> Option<&Set> {
        fn set(node: &Node) -> Option<&Set> {
            match node {
                Node::Leaf(Leaf::In(set, _)) => Some(set),
                _ => None,
            }
        }
        match self.root.as_ref()? {
            Node::All(nodes) => nodes.iter().find_map(set),
            node => set(node),
        }
    }

    /// Some term can only be decided by the file text: `content:`, or plain
    /// words when contents are searched.
    pub fn reads_text(&self, contents: bool) -> bool {
        self.root.as_ref().is_some_and(|n| n.reads_text(contents))
    }

    /// Every word that may be looked for in the file text, in lowercase. In a
    /// text without any of them, each such term fails as in an empty one.
    pub(crate) fn text_words(&self, contents: bool) -> Vec<&str> {
        fn collect<'q>(node: &'q Node, contents: bool, words: &mut Vec<&'q str>) {
            match node {
                Node::All(nodes) | Node::Any(nodes) => nodes.iter().for_each(|n| collect(n, contents, words)),
                Node::Not(node) => collect(node, contents, words),
                Node::Leaf(Leaf::Content(word)) => words.push(word),
                Node::Leaf(Leaf::Text(Text { find: Find::Part(word), in_text: true, .. })) if contents => words.push(word),
                Node::Leaf(_) => {}
            }
        }
        let mut words = Vec::new();
        if let Some(root) = &self.root {
            collect(root, contents, &mut words);
        }
        words
    }

    /// Some match may depend on a word that is not in the file text.
    pub fn excludes_text(&self) -> bool {
        fn any(node: &Node, not: bool) -> bool {
            match node {
                Node::All(nodes) | Node::Any(nodes) => nodes.iter().any(|n| any(n, not)),
                Node::Not(node) => any(node, !not),
                Node::Leaf(Leaf::Content(_)) => not,
                Node::Leaf(_) => false,
            }
        }
        self.root.as_ref().is_some_and(|n| any(n, false))
    }

    /// `text` is called at most once, and only for files, when some term
    /// needs the text. It returns the decoded text in any case. With
    /// `contents`, plain words may be in the text instead of the name.
    pub fn matches(&self, item: &Item<'_>, contents: bool, text: impl FnOnce() -> Option<String>) -> bool {
        let Some(root) = &self.root else { return true };
        let subject = Subject { item, contents, place: OnceCell::new(), text: OnceCell::new(), read: Cell::new(Some(text)) };
        root.test(&subject)
    }

    /// Checks the name alone. Terms about anything else do not match.
    pub fn matches_name(&self, name: &str) -> bool {
        let lower = lower(name);
        let path = || PathBuf::from(name);
        let item = Item {
            name,
            lower: &lower,
            kind: Kind::File,
            size: None,
            modified_ms: None,
            created_ms: None,
            attributes: 0,
            path: &path,
        };
        self.matches(&item, false, || None)
    }

    /// The plain words, in order.
    #[cfg(test)]
    pub(crate) fn words(&self) -> Vec<String> {
        fn collect(node: &Node, words: &mut Vec<String>) {
            match node {
                Node::All(nodes) | Node::Any(nodes) => nodes.iter().for_each(|n| collect(n, words)),
                Node::Not(node) => collect(node, words),
                Node::Leaf(Leaf::Text(Text { find: Find::Part(word), in_text: true, .. })) => words.push(word.clone()),
                Node::Leaf(_) => {}
            }
        }
        let mut words = Vec::new();
        if let Some(root) = &self.root {
            collect(root, &mut words);
        }
        words
    }
}

pub(crate) fn unix_ms(time: SystemTime) -> i64 {
    match time.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_millis() as i64,
        Err(e) => -(e.duration().as_millis() as i64),
    }
}

fn local_today() -> Day {
    let now = unix_ms(SystemTime::now());
    let utc = Day::of_ms(now);
    [utc.plus(1), utc, utc.plus(-1)].into_iter().find(|d| d.start_ms() <= now).unwrap_or(utc)
}

enum Node {
    All(Vec<Node>),
    Any(Vec<Node>),
    Not(Box<Node>),
    Leaf(Leaf),
}

enum Leaf {
    Text(Text),
    Kind(Kind),
    Extensions(Vec<String>),
    Size(Range),
    Modified(Range),
    Created(Range),
    /// Lowercase.
    Content(String),
    /// Lowercase, without a separator at the end.
    Parent(String),
    Depth(Range),
    Length(Range),
    Attributes(u32),
    /// The full paths of the items in the set, as `Place::lower`.
    In(Set, HashSet<String>),
}

/// Items that are kept elsewhere than in the file system.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Set {
    /// The items that have the tag of this lowercase name.
    Tag(String),
    /// What was opened lately, as Windows keeps it.
    Recent,
    /// Files whose text is about this, by meaning, closest first.
    About(String),
    /// What Git reports as changed in the working tree.
    Changed,
    /// The items whose memo has this lowercase text, or any memo when empty.
    Memo(String),
}

struct Text {
    find: Find,
    case: bool,
    /// Checked against the full path instead of the name.
    path: bool,
    /// May be in the file text instead, when contents are searched.
    in_text: bool,
}

/// The text to find is lowercase unless the case matters.
enum Find {
    Part(String),
    Word(String),
    Start(String),
    End(String),
    /// Has to match all of it.
    Wildcard(String),
    Regex(Regex),
    Never,
}

/// Bounds are inclusive.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Range {
    min: Option<i64>,
    max: Option<i64>,
}

impl Range {
    fn has(self, value: i64) -> bool {
        self.min.is_none_or(|m| value >= m) && self.max.is_none_or(|m| value <= m)
    }
}

struct Subject<'s, F> {
    item: &'s Item<'s>,
    contents: bool,
    place: OnceCell<Place>,
    text: OnceCell<Option<String>>,
    read: Cell<Option<F>>,
}

impl<F: FnOnce() -> Option<String>> Subject<'_, F> {
    fn place(&self) -> &Place {
        self.place.get_or_init(|| Place::of(&(self.item.path)()))
    }

    /// Lowercase.
    fn text(&self) -> Option<&str> {
        let read = || self.read.take().filter(|_| self.item.kind == Kind::File)?().map(|t| lower(&t));
        self.text.get_or_init(read).as_deref()
    }
}

/// Where an item is, with the separators of this system.
struct Place {
    raw: String,
    lower: String,
    parent: String,
    depth: i64,
}

impl Place {
    fn of(path: &Path) -> Self {
        let raw = separators(&path.to_string_lossy());
        let parent = path.parent().map_or_else(String::new, |p| folder(&p.to_string_lossy()));
        let depth = path.components().filter(|c| matches!(c, Component::Normal(_))).count() as i64;
        Self { lower: lower(&raw), raw, parent, depth }
    }
}

fn separators(text: &str) -> String {
    text.replace(['/', '\\'], MAIN_SEPARATOR_STR)
}

fn folder(text: &str) -> String {
    separators(&lower(text.trim())).trim_end_matches(MAIN_SEPARATOR).to_owned()
}

impl Node {
    fn test<F: FnOnce() -> Option<String>>(&self, s: &Subject<'_, F>) -> bool {
        match self {
            Node::All(nodes) => nodes.iter().all(|n| n.test(s)),
            Node::Any(nodes) => nodes.iter().any(|n| n.test(s)),
            Node::Not(node) => !node.test(s),
            Node::Leaf(leaf) => leaf.test(s),
        }
    }

    /// Reading the path costs more than checking the name, and reading the
    /// text more still.
    fn cost(&self) -> u8 {
        match self {
            Node::All(nodes) | Node::Any(nodes) => nodes.iter().map(Node::cost).max().unwrap_or(0),
            Node::Not(node) => node.cost(),
            Node::Leaf(Leaf::Content(_)) => 2,
            Node::Leaf(Leaf::Text(t)) if t.path || t.in_text => 1,
            Node::Leaf(Leaf::Parent(_) | Leaf::Depth(_) | Leaf::In(..)) => 1,
            Node::Leaf(_) => 0,
        }
    }

    fn reads_text(&self, contents: bool) -> bool {
        match self {
            Node::All(nodes) | Node::Any(nodes) => nodes.iter().any(|n| n.reads_text(contents)),
            Node::Not(node) => node.reads_text(contents),
            Node::Leaf(Leaf::Content(_)) => true,
            Node::Leaf(Leaf::Text(t)) => contents && t.in_text,
            Node::Leaf(_) => false,
        }
    }
}

impl Leaf {
    fn test<F: FnOnce() -> Option<String>>(&self, s: &Subject<'_, F>) -> bool {
        let item = s.item;
        let file = item.kind == Kind::File;
        match self {
            Leaf::Text(text) => text.test(s),
            Leaf::Kind(kind) => item.kind == *kind,
            Leaf::Extensions(list) => file && item.lower.rsplit_once('.').is_some_and(|(_, x)| list.iter().any(|e| e == x)),
            Leaf::Size(range) => file && item.size.is_some_and(|n| range.has(i64::try_from(n).unwrap_or(i64::MAX))),
            Leaf::Modified(range) => item.modified_ms.is_some_and(|ms| range.has(ms)),
            Leaf::Created(range) => item.created_ms.is_some_and(|ms| range.has(ms)),
            Leaf::Content(word) => s.text().is_some_and(|t| t.contains(word.as_str())),
            Leaf::Parent(parent) => s.place().parent == *parent,
            Leaf::Depth(range) => range.has(s.place().depth),
            Leaf::Length(range) => range.has(item.name.chars().count() as i64),
            Leaf::Attributes(mask) => item.attributes & mask == *mask,
            Leaf::In(_, items) => !items.is_empty() && items.contains(&s.place().lower),
        }
    }
}

impl Text {
    fn test<F: FnOnce() -> Option<String>>(&self, s: &Subject<'_, F>) -> bool {
        let exact = self.case || matches!(self.find, Find::Regex(_));
        let hay = match (self.path, exact) {
            (false, false) => s.item.lower,
            (false, true) => s.item.name,
            (true, false) => &s.place().lower,
            (true, true) => &s.place().raw,
        };
        let found = match &self.find {
            Find::Part(word) => hay.contains(word.as_str()),
            Find::Word(word) => whole_word(hay, word),
            Find::Start(start) => hay.starts_with(start.as_str()),
            Find::End(end) => hay.ends_with(end.as_str()),
            Find::Wildcard(wildcard) => fits(wildcard, hay),
            Find::Regex(regex) => regex.is_match(hay),
            Find::Never => false,
        };
        found || (self.in_text && s.contents && matches!(&self.find, Find::Part(w) if s.text().is_some_and(|t| t.contains(w.as_str()))))
    }
}

fn whole_word(hay: &str, word: &str) -> bool {
    hay.match_indices(word).any(|(i, _)| {
        let before = hay[..i].chars().next_back();
        let after = hay[i + word.len()..].chars().next();
        !before.is_some_and(char::is_alphanumeric) && !after.is_some_and(char::is_alphanumeric)
    })
}

/// Only the last `*` is ever tried again, so this takes at most as many steps
/// as the product of both lengths.
fn fits(wildcard: &str, name: &str) -> bool {
    let (mut pattern, mut rest) = (wildcard.chars(), name.chars());
    let mut star = None;
    loop {
        let mut next = rest.clone();
        match (pattern.next(), next.next()) {
            (Some('*'), _) => star = Some((pattern.clone(), rest.clone())),
            (Some(p), Some(c)) if p == '?' || p == c => rest = next,
            (None, None) => return true,
            _ => {
                let Some((after, from)) = &mut star else { return false };
                if from.next().is_none() {
                    return false;
                }
                (pattern, rest) = (after.clone(), from.clone());
            }
        }
    }
}

enum Token {
    Term(Term),
    Or,
    Not,
    Open,
    Close,
}

struct Term {
    text: String,
    /// Where the quoted part starts, in which `:` is just text.
    literal: usize,
    /// Only modifiers, for the group right after it.
    group: bool,
}

fn tokens(text: &str) -> Vec<Token> {
    let mut tokens = Vec::new();
    let mut term = String::new();
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                // Right after `key:` the quotes hold its value.
                if !term.ends_with(':') {
                    end(&mut tokens, &mut term, false);
                }
                let literal = term.len();
                term.extend(chars.by_ref().take_while(|&c| c != '"'));
                tokens.push(Token::Term(Term { text: std::mem::take(&mut term), literal, group: false }));
            }
            c if c.is_whitespace() => end(&mut tokens, &mut term, false),
            '|' | '<' | '>' if in_regex(&term) => term.push(c),
            '|' => {
                end(&mut tokens, &mut term, false);
                tokens.push(Token::Or);
            }
            '!' if term.is_empty() => tokens.push(Token::Not),
            '<' if only_modifiers(&term) => {
                end(&mut tokens, &mut term, true);
                tokens.push(Token::Open);
            }
            // As in `size:>1mb`.
            '<' | '>' if term.ends_with(':') => term.push(c),
            '<' => {
                end(&mut tokens, &mut term, false);
                tokens.push(Token::Open);
            }
            '>' => {
                end(&mut tokens, &mut term, false);
                tokens.push(Token::Close);
            }
            c => term.push(c),
        }
    }
    end(&mut tokens, &mut term, false);
    tokens
}

fn end(tokens: &mut Vec<Token>, term: &mut String, group: bool) {
    if !term.is_empty() {
        let text = std::mem::take(term);
        tokens.push(Token::Term(Term { literal: text.len(), text, group }));
    }
}

fn in_regex(term: &str) -> bool {
    modifiers(term, term.len(), Mods::default()).0.regex
}

fn only_modifiers(term: &str) -> bool {
    !term.is_empty() && modifiers(term, term.len(), Mods::default()).1 == term.len()
}

#[derive(Clone, Copy, Default)]
struct Mods {
    case: bool,
    whole_word: bool,
    /// Path or name, when not decided by the text itself.
    path: Option<bool>,
    regex: bool,
    only: Option<Kind>,
}

impl Mods {
    fn with(mut self, name: &str) -> Option<Self> {
        match name {
            "case" => self.case = true,
            "nocase" => self.case = false,
            "ww" | "wholeword" | "wholewords" => self.whole_word = true,
            "path" => self.path = Some(true),
            "nopath" => self.path = Some(false),
            "regex" => self.regex = true,
            "file" | "files" => self.only = Some(Kind::File),
            "folder" | "folders" => self.only = Some(Kind::Dir),
            _ => return None,
        }
        Some(self)
    }
}

/// Reads the modifiers at the start of a term, and returns how much of it
/// they take. What follows `regex:` is all pattern.
fn modifiers(text: &str, literal: usize, mut mods: Mods) -> (Mods, usize) {
    let mut used = 0;
    while let Some(colon) = text[used..].find(':').map(|i| used + i).filter(|&i| i < literal && !mods.regex) {
        let Some(next) = mods.with(&lower(&text[used..colon])) else { break };
        (mods, used) = (next, colon + 1);
    }
    (mods, used)
}

fn combine(mut nodes: Vec<Node>, make: fn(Vec<Node>) -> Node) -> Option<Node> {
    if nodes.len() < 2 {
        return nodes.pop();
    }
    nodes.sort_by_key(Node::cost);
    Some(make(nodes))
}

fn restrict(only: Option<Kind>, node: Option<Node>) -> Option<Node> {
    match (only, node) {
        (Some(kind), node) => combine([Node::Leaf(Leaf::Kind(kind))].into_iter().chain(node).collect(), Node::All),
        (None, node) => node,
    }
}

struct Parser {
    tokens: Peekable<std::vec::IntoIter<Token>>,
    today: Day,
}

impl Parser {
    /// Up to the `>` that closes the group, which a top level ignores.
    fn all(&mut self, mods: Mods, depth: usize) -> Vec<Node> {
        let mut nodes = Vec::new();
        while let Some(token) = self.tokens.peek() {
            if matches!(token, Token::Close) {
                self.tokens.next();
                if depth > 0 {
                    break;
                }
            } else {
                nodes.extend(self.any(mods, depth));
            }
        }
        nodes
    }

    fn any(&mut self, mods: Mods, depth: usize) -> Option<Node> {
        let mut nodes: Vec<Node> = self.one(mods, depth).into_iter().collect();
        while self.tokens.next_if(|t| matches!(t, Token::Or)).is_some() {
            nodes.extend(self.one(mods, depth));
        }
        combine(nodes, Node::Any)
    }

    fn one(&mut self, mods: Mods, depth: usize) -> Option<Node> {
        let mut negate = false;
        while self.tokens.next_if(|t| matches!(t, Token::Not)).is_some() {
            negate = !negate;
        }
        let node = match self.tokens.next_if(|t| !matches!(t, Token::Close))? {
            Token::Open if depth < MAX_DEPTH => combine(self.all(mods, depth + 1), Node::All),
            Token::Term(term) if term.group => {
                let (mut mods, _) = modifiers(&term.text, term.literal, mods);
                let only = mods.only.take();
                restrict(only, self.one(mods, depth))
            }
            Token::Term(term) => self.term(&term, mods),
            Token::Open | Token::Or | Token::Not | Token::Close => None,
        };
        node.map(|n| if negate { Node::Not(Box::new(n)) } else { n })
    }

    fn term(&self, term: &Term, mods: Mods) -> Option<Node> {
        let (mut mods, used) = modifiers(&term.text, term.literal, mods);
        let only = mods.only.take();
        let rest = &term.text[used..];
        let node = (!rest.trim().is_empty()).then(|| self.leaf(rest, term.literal - used, mods));
        restrict(only, node)
    }

    fn leaf(&self, text: &str, literal: usize, mods: Mods) -> Node {
        let path = mods.path == Some(true);
        if mods.regex {
            let regex = RegexBuilder::new(text)
                .case_insensitive(!mods.case)
                .size_limit(MAX_REGEX)
                .dfa_size_limit(MAX_REGEX)
                .build();
            let find = regex.map_or(Find::Never, Find::Regex);
            return Node::Leaf(Leaf::Text(Text { find, case: mods.case, path, in_text: false }));
        }
        let function = text[..literal].find(':').and_then(|i| self.function(&lower(&text[..i]), &text[i + 1..], mods));
        function.unwrap_or_else(|| word(text, mods))
    }

    /// None if the key or its value is not understood.
    fn function(&self, key: &str, value: &str, mods: Mods) -> Option<Node> {
        let v = lower(value.trim());
        let leaf = match key {
            "ext" => Leaf::Extensions(v.split([',', ';']).map(nlsearch::extension).collect::<Option<_>>()?),
            "type" => Leaf::Kind(match v.as_str() {
                "file" | "files" | "파일" => Kind::File,
                "folder" | "folders" | "dir" | "폴더" => Kind::Dir,
                _ => return None,
            }),
            "size" => Leaf::Size(sizes(&v)?),
            "modified" | "dm" | "datemodified" => Leaf::Modified(dates(&v, self.today)?),
            "created" | "dc" | "datecreated" => Leaf::Created(dates(&v, self.today)?),
            "content" if !v.is_empty() => Leaf::Content(v.replace('"', "")),
            "parent" | "infolder" if !v.is_empty() => Leaf::Parent(folder(&v)),
            "depth" | "parents" => Leaf::Depth(counts(&v)?),
            "len" => Leaf::Length(counts(&v)?),
            "startwith" | "endwith" if !value.is_empty() => {
                let mut text = if mods.case { value.to_owned() } else { lower(value) };
                let path = mods.path == Some(true);
                if path {
                    text = separators(&text);
                }
                let find = if key == "startwith" { Find::Start(text) } else { Find::End(text) };
                Leaf::Text(Text { find, case: mods.case, path, in_text: false })
            }
            "attrib" | "attributes" => Leaf::Attributes(attributes(&v)?),
            "tag" => match v.replace('"', "").trim() {
                "" => return None,
                name => Leaf::In(Set::Tag(name.to_owned()), HashSet::new()),
            },
            "recent" if v.is_empty() => Leaf::In(Set::Recent, HashSet::new()),
            "git" if v == "changed" => Leaf::In(Set::Changed, HashSet::new()),
            "memo" | "메모" => Leaf::In(Set::Memo(v.replace('"', "").trim().to_owned()), HashSet::new()),
            "about" => match v.replace('"', "").trim() {
                "" => return None,
                text => Leaf::In(Set::About(text.to_owned()), HashSet::new()),
            },
            _ => return None,
        };
        Some(Node::Leaf(leaf))
    }
}

/// A word is found in the name, or in the path when it has a separator.
/// With `*` or `?` it has to match all of it.
fn word(text: &str, mods: Mods) -> Node {
    let path = mods.path.unwrap_or_else(|| text.contains(['\\', '/']));
    let mut word = if mods.case { text.to_owned() } else { lower(text) };
    if path {
        word = separators(&word);
    }
    let find = if word.contains(['*', '?']) {
        Find::Wildcard(word)
    } else if mods.whole_word {
        Find::Word(word)
    } else {
        Find::Part(word)
    };
    let in_text = matches!(find, Find::Part(_)) && !mods.case && !path;
    Node::Leaf(Leaf::Text(Text { find, case: mods.case, path, in_text }))
}

/// `>a`, `>=a`, `<b`, `<=b`, `=a`, `a..b`, `a..` or `..b`. A value alone is a
/// lower bound if `alone_is_min`, and covers its own range otherwise.
fn interval<T: Copy + PartialOrd>(
    text: &str,
    one: impl Fn(&str) -> Option<(T, T)>,
    step: impl Fn(T, i64) -> T,
    alone_is_min: bool,
) -> Option<(Option<T>, Option<T>)> {
    let side = |s: &str, upper: bool| -> Option<Option<T>> {
        if s.is_empty() {
            return Some(None);
        }
        one(s).map(|(a, b)| Some(if upper { b } else { a }))
    };
    let (min, max) = if let Some(v) = text.strip_prefix(">=") {
        (Some(one(v)?.0), None)
    } else if let Some(v) = text.strip_prefix('>') {
        (Some(step(one(v)?.1, 1)), None)
    } else if let Some(v) = text.strip_prefix("<=") {
        (None, Some(one(v)?.1))
    } else if let Some(v) = text.strip_prefix('<') {
        (None, Some(step(one(v)?.0, -1)))
    } else if let Some(v) = text.strip_prefix('=') {
        let (a, b) = one(v)?;
        (Some(a), Some(b))
    } else if let Some((a, b)) = text.split_once("..") {
        (side(a, false)?, side(b, true)?)
    } else {
        let (a, b) = one(text)?;
        (Some(a), (!alone_is_min).then_some(b))
    };
    match (min, max) {
        (None, None) => None,
        (Some(a), Some(b)) if a > b => None,
        pair => Some(pair),
    }
}

/// A size alone is a lower bound. Words such as `large` cover their range.
fn sizes(text: &str) -> Option<Range> {
    let named = |s: &str| {
        Some(match s {
            "empty" => (0, 0),
            "tiny" => (1, 10 * KB),
            "small" => (10 * KB + 1, 100 * KB),
            "medium" => (100 * KB + 1, MB),
            "large" => (MB + 1, 16 * MB),
            "huge" => (16 * MB + 1, 128 * MB),
            "gigantic" => (128 * MB + 1, i64::MAX),
            _ => return None,
        })
    };
    let one = |s: &str| named(s).or_else(|| i64::try_from(nlsearch::size_value(s)?).ok().map(|n| (n, n)));
    let (min, max) = match named(text) {
        Some((a, b)) => (Some(a), Some(b)),
        None => interval(text, one, i64::saturating_add, true)?,
    };
    Some(Range { min, max })
}

/// In ms. Weeks start on Monday.
fn dates(text: &str, today: Day) -> Option<Range> {
    let named = |s: &str| {
        let monday = today.plus(-today.weekday());
        let (year, month, _) = today.ymd();
        match s {
            "today" => Some((today, today)),
            "yesterday" => Some((today.plus(-1), today.plus(-1))),
            "thisweek" => Some((monday, monday.plus(6))),
            "lastweek" => Some((monday.plus(-7), monday.plus(-1))),
            "thismonth" => nlsearch::month_range(year, month),
            "lastmonth" => {
                let (year, month, _) = today.months_back(1).ymd();
                nlsearch::month_range(year, month)
            }
            "thisyear" => nlsearch::year_range(year),
            "lastyear" => nlsearch::year_range(year - 1),
            _ => None,
        }
    };
    let one = |s: &str| named(s).or_else(|| nlsearch::day_value(s));
    let (first, last) = interval(text, one, Day::plus, false)?;
    Some(Range { min: first.map(Day::start_ms), max: last.map(|d| d.plus(1).start_ms() - 1) })
}

fn counts(text: &str) -> Option<Range> {
    let one = |s: &str| s.parse::<i64>().ok().filter(|n| *n >= 0).map(|n| (n, n));
    let (min, max) = interval(text, one, i64::saturating_add, false)?;
    Some(Range { min, max })
}

/// All the given letters have to be set.
fn attributes(text: &str) -> Option<u32> {
    let mask = text.chars().try_fold(0, |mask, c| {
        let bit = match c.to_ascii_uppercase() {
            'R' => 0x1,
            'H' => 0x2,
            'S' => 0x4,
            'D' => 0x10,
            'A' => 0x20,
            'N' => 0x80,
            'T' => 0x100,
            'P' => 0x200,
            'L' => 0x400,
            'C' => 0x800,
            'O' => 0x1000,
            'I' => 0x2000,
            'E' => 0x4000,
            _ => return None,
        };
        Some(mask | bit)
    })?;
    (mask != 0).then_some(mask)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    /// A Thursday.
    fn today() -> Day {
        Day::parse("2026-12-03").unwrap()
    }

    fn ms(day: &str) -> i64 {
        Day::parse(day).unwrap().start_ms()
    }

    struct Sample {
        path: PathBuf,
        kind: Kind,
        size: Option<u64>,
        modified_ms: Option<i64>,
        created_ms: Option<i64>,
        attributes: u32,
        text: Option<&'static str>,
    }

    fn file(path: &str) -> Sample {
        let path = PathBuf::from(path);
        Sample { path, kind: Kind::File, size: Some(0), modified_ms: None, created_ms: None, attributes: 0, text: None }
    }

    fn dir(path: &str) -> Sample {
        Sample { kind: Kind::Dir, size: None, ..file(path) }
    }

    fn check(query: &str, sample: &Sample, contents: bool) -> bool {
        let name = sample.path.file_name().unwrap().to_string_lossy().into_owned();
        let path = || sample.path.clone();
        let lower = lower(&name);
        let item = Item {
            name: &name,
            lower: &lower,
            kind: sample.kind,
            size: sample.size,
            modified_ms: sample.modified_ms,
            created_ms: sample.created_ms,
            attributes: sample.attributes,
            path: &path,
        };
        let read = Cell::new(0);
        let found = Query::parse_on(query, today()).matches(&item, contents, || {
            read.set(read.get() + 1);
            sample.text.map(String::from)
        });
        assert!(read.get() <= 1);
        found
    }

    fn all(query: &str, samples: &[Sample]) -> Vec<String> {
        let hit = |s: &&Sample| check(query, s, false);
        samples.iter().filter(hit).map(|s| s.path.file_name().unwrap().to_string_lossy().into_owned()).collect()
    }

    fn names(query: &str, names: &[&str]) -> Vec<String> {
        all(query, &names.iter().map(|n| file(n)).collect::<Vec<_>>())
    }

    #[test]
    fn operators_combine_terms() {
        let list = ["report 2024.pdf", "report 2025.docx", "budget 2024.xlsx", "notes.txt"];
        assert_eq!(names("report 2024", &list), ["report 2024.pdf"]);
        assert_eq!(names("report|budget", &list), ["report 2024.pdf", "report 2025.docx", "budget 2024.xlsx"]);
        assert_eq!(names("2024 report|budget", &list), ["report 2024.pdf", "budget 2024.xlsx"]);
        assert_eq!(names("report | notes", &list), ["report 2024.pdf", "report 2025.docx", "notes.txt"]);
        assert_eq!(names("!report", &list), ["budget 2024.xlsx", "notes.txt"]);
        assert_eq!(names("!!report 2025", &list), ["report 2025.docx"]);
        assert_eq!(names("<report|budget> !2025", &list), ["report 2024.pdf", "budget 2024.xlsx"]);
        assert_eq!(names("!<report|budget>", &list), ["notes.txt"]);
        assert_eq!(names("<<report <2025|xlsx>>|notes>", &list), ["report 2025.docx", "notes.txt"]);
        assert_eq!(names("\"report 2024\"|\"a|b\"", &list), ["report 2024.pdf"]);
        assert_eq!(names("\"t 2\"", &list), ["report 2024.pdf", "report 2025.docx", "budget 2024.xlsx"]);
        assert_eq!(names("\"!report\"", &list), Vec::<String>::new());
    }

    #[test]
    fn unbalanced_text_is_read_sensibly() {
        let list = ["report 2024.pdf", "notes.txt"];
        for (query, want) in [
            ("<report", &["report 2024.pdf"][..]),
            ("report>", &["report 2024.pdf"]),
            ("<<<notes", &["notes.txt"]),
            ("> notes >", &["notes.txt"]),
            ("report |", &["report 2024.pdf"]),
            ("| notes", &["notes.txt"]),
            ("!", &["report 2024.pdf", "notes.txt"]),
            ("<>", &["report 2024.pdf", "notes.txt"]),
            ("\"notes", &["notes.txt"]),
            ("ext:\"pdf", &["report 2024.pdf"]),
        ] {
            assert_eq!(names(query, &list), want, "{query}");
        }
        for empty in ["", "  ", "<>", "\"\" \" \"", "!", "| |", "case:", "<<>>"] {
            assert!(Query::parse_on(empty, today()).is_empty(), "{empty}");
        }
        let deep = format!("{}a{}", "<".repeat(10_000), ">".repeat(10_000));
        assert!(Query::parse_on(&deep, today()).matches_name("a"));
        assert!(Query::parse_on(&"!".repeat(10_000), today()).is_empty());
    }

    #[test]
    fn modifiers_change_how_words_match() {
        let list = ["Report.pdf", "report-final.pdf", "reports.pdf", "Read Me.txt"];
        assert_eq!(names("case:Report", &list), ["Report.pdf"]);
        assert_eq!(names("case:<Report|Me>", &list), ["Report.pdf", "Read Me.txt"]);
        assert_eq!(names("case:nocase:report", &list), ["Report.pdf", "report-final.pdf", "reports.pdf"]);
        assert_eq!(names("ww:report", &list), ["Report.pdf", "report-final.pdf"]);
        assert_eq!(names("wholeword:\"read me\"", &list), ["Read Me.txt"]);
        assert_eq!(names("regex:^rep.*s\\.pdf$", &list), ["reports.pdf"]);
        assert_eq!(names("regex:^(report|read)", &list), ["Report.pdf", "report-final.pdf", "reports.pdf", "Read Me.txt"]);
        assert_eq!(names("case:regex:^r", &list), ["report-final.pdf", "reports.pdf"]);
        assert_eq!(names("regex:\"d m\"", &list), ["Read Me.txt"]);
        assert_eq!(names("REGEX:<a|b>", &list), Vec::<String>::new());
        for bad in ["regex:(", "regex:a{99999999}"] {
            assert_eq!(names(bad, &list), Vec::<String>::new(), "{bad}");
            assert!(!Query::parse_on(bad, today()).is_empty());
        }
        assert_eq!(names("!regex:(", &list).len(), list.len());
    }

    #[test]
    fn files_and_folders_can_be_chosen() {
        let list = [file("a.pdf"), dir("a folder"), file("b.txt")];
        assert_eq!(all("file:", &list), ["a.pdf", "b.txt"]);
        assert_eq!(all("folder:", &list), ["a folder"]);
        assert_eq!(all("files:a", &list), ["a.pdf"]);
        assert_eq!(all("folders:<a|b>", &list), ["a folder"]);
        assert_eq!(all("!file:", &list), ["a folder"]);
        assert_eq!(all("type:folder", &list), ["a folder"]);
        assert_eq!(all("type:파일 a", &list), ["a.pdf"]);
        assert_eq!(all("type:link", &list), Vec::<String>::new());
    }

    #[test]
    fn functions_check_name_size_and_attributes() {
        let sized = |name: &str, size: u64, attributes: u32| Sample { size: Some(size), attributes, ..file(name) };
        let list = [
            sized("a.PDF", 0, 0x20),
            sized("b.docx", 5 << 10, 0x1 | 0x20),
            sized("c.txt", 50 << 10, 0x2),
            sized("d.mp4", 200 << 20, 0x2 | 0x4),
            Sample { attributes: 0x10, ..dir("docs.pdf") },
        ];
        for (query, want) in [
            ("ext:pdf", &["a.PDF"][..]),
            ("ext:pdf;docx", &["a.PDF", "b.docx"]),
            ("EXT:.PDF,*.txt", &["a.PDF", "c.txt"]),
            ("size:empty", &["a.PDF"]),
            ("size:tiny", &["b.docx"]),
            ("size:small", &["c.txt"]),
            ("size:gigantic", &["d.mp4"]),
            ("size:>small", &["d.mp4"]),
            ("size:>5kb", &["c.txt", "d.mp4"]),
            ("size:>=5kb", &["b.docx", "c.txt", "d.mp4"]),
            ("size:<5kb", &["a.PDF"]),
            ("size:1kb..100kb", &["b.docx", "c.txt"]),
            ("size:5kb", &["b.docx", "c.txt", "d.mp4"]),
            ("size:=5kb", &["b.docx"]),
            ("len:5", &["a.PDF", "c.txt", "d.mp4"]),
            ("len:>5", &["b.docx", "docs.pdf"]),
            ("len:..5 !ext:pdf", &["c.txt", "d.mp4"]),
            ("startwith:D", &["d.mp4", "docs.pdf"]),
            ("endwith:.pdf", &["a.PDF", "docs.pdf"]),
            ("case:endwith:.pdf", &["docs.pdf"]),
            ("attrib:h", &["c.txt", "d.mp4"]),
            ("attributes:HS", &["d.mp4"]),
            ("attrib:ra", &["b.docx"]),
            ("attrib:d", &["docs.pdf"]),
        ] {
            assert_eq!(all(query, &list), want, "{query}");
        }
        for word in ["size:abc", "size:2gb..1gb", "attrib:z", "len:-1", "ext:a+b", "xsize:1gb", "nokey:x"] {
            let query = Query::parse_on(word, today());
            assert_eq!(query.words(), [lower(word)], "{word}");
        }
    }

    #[test]
    fn dates_can_be_relative() {
        let at = |name: &str, modified: &str, created: &str| Sample {
            modified_ms: Some(ms(modified) + 1000),
            created_ms: Some(ms(created)),
            ..file(name)
        };
        let list = [
            at("today", "2026-12-03", "2020-01-01"),
            at("yesterday", "2026-12-02", "2026-12-02"),
            at("monday", "2026-11-30", "2026-11-30"),
            at("last week", "2026-11-23", "2026-11-23"),
            at("last month", "2026-11-01", "2025-06-15"),
            at("last year", "2025-12-31", "2025-12-31"),
            Sample { modified_ms: None, ..file("unknown") },
        ];
        for (query, want) in [
            ("dm:today", &["today"][..]),
            ("modified:yesterday", &["yesterday"]),
            ("datemodified:thisweek", &["today", "yesterday", "monday"]),
            ("dm:lastweek", &["last week"]),
            ("dm:thismonth", &["today", "yesterday"]),
            ("dm:lastmonth", &["monday", "last week", "last month"]),
            ("dm:thisyear !dm:thismonth", &["monday", "last week", "last month"]),
            ("dm:lastyear", &["last year"]),
            ("dm:>=yesterday", &["today", "yesterday"]),
            ("dm:>yesterday", &["today"]),
            ("dm:<thisweek", &["last week", "last month", "last year"]),
            ("dm:<=2025", &["last year"]),
            ("dm:<2025-12-31", Vec::<&str>::new().as_slice()),
            ("dm:2026-11", &["monday", "last week", "last month"]),
            ("dm:lastweek..yesterday", &["yesterday", "monday", "last week"]),
            ("modified:2026-11-30..", &["today", "yesterday", "monday"]),
            ("dc:2025", &["last month", "last year"]),
            ("created:lastyear|dc:<2021", &["today", "last month", "last year"]),
            ("datecreated:today", Vec::<&str>::new().as_slice()),
        ] {
            assert_eq!(all(query, &list), want, "{query}");
        }
        for word in ["dm:2024-02-30", "dm:someday", "dm:today..lastyear"] {
            assert_eq!(Query::parse_on(word, today()).words(), [word], "{word}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn paths_can_be_searched() {
        let list = [
            file(r"C:\Users\me\Docs\report.pdf"),
            dir(r"C:\Users\me\Docs"),
            file(r"C:\top.txt"),
            file(r"D:\Docs\old\report.txt"),
        ];
        for (query, want) in [
            (r"docs\", &["report.pdf", "report.txt"][..]),
            ("docs/report", &["report.pdf"]),
            ("me\\docs", &["report.pdf", "Docs"]),
            ("path:users", &["report.pdf", "Docs"]),
            ("nopath:docs\\", Vec::<&str>::new().as_slice()),
            (r"c:\*.txt", &["top.txt"]),
            (r"*\docs\*.p?f", &["report.pdf"]),
            (r"case:path:\Docs\", &["report.pdf", "report.txt"]),
            (r"case:path:\docs\", Vec::<&str>::new().as_slice()),
            (r"path:regex:^d:\\docs", &["report.txt"]),
            (r"parent:c:\users\me\docs", &["report.pdf"]),
            (r"infolder:C:/USERS/ME/DOCS/", &["report.pdf"]),
            (r"parent:c:\", &["top.txt"]),
            ("depth:1", &["top.txt"]),
            ("depth:>3", &["report.pdf"]),
            ("parents:3..", &["report.pdf", "Docs", "report.txt"]),
            (r"path:startwith:d:\docs", &["report.txt"]),
            (r"report !\old\", &["report.pdf"]),
        ] {
            assert_eq!(all(query, &list), want, "{query}");
        }
    }

    #[test]
    fn the_path_is_built_only_when_needed() {
        let built = Cell::new(0);
        let path = || {
            built.set(built.get() + 1);
            PathBuf::from("x")
        };
        let item = Item {
            name: "a.txt",
            lower: "a.txt",
            kind: Kind::File,
            size: Some(1),
            modified_ms: None,
            created_ms: None,
            attributes: 0,
            path: &path,
        };
        let q = |text: &str| Query::parse_on(text, today()).matches(&item, false, || None);
        assert!(q("a ext:txt size:1 len:5 !b"));
        assert_eq!(built.get(), 0);
        assert!(!q(r"b x\ path:x depth:1"));
        assert_eq!(built.get(), 0);
        assert!(q(r"x\|path:x depth:1"));
        assert_eq!(built.get(), 1);
    }

    #[test]
    fn text_is_read_once_and_only_when_needed() {
        let doc = |name: &str, text: &'static str| Sample { text: Some(text), ..file(name) };
        let list = [doc("plan.txt", "The BUDGET for 2026"), doc("budget.md", "nothing"), dir("budget plan")];
        let found = |query: &str, contents: bool| {
            list.iter().filter(|s| check(query, s, contents)).map(|s| s.path.to_string_lossy().into_owned()).collect::<Vec<_>>()
        };
        assert_eq!(found("budget", true), ["plan.txt", "budget.md", "budget plan"]);
        assert_eq!(found("budget", false), ["budget.md", "budget plan"]);
        assert_eq!(found("plan 2026", true), ["plan.txt"]);
        assert_eq!(found("content:budget", false), ["plan.txt"]);
        assert_eq!(found("content:\"budget for\" content:2026", false), ["plan.txt"]);
        assert_eq!(found("content:budget|ext:md", false), ["plan.txt", "budget.md"]);
        assert_eq!(found("*plan*", true), ["plan.txt", "budget plan"]);
        assert_eq!(found("case:BUDGET", true), Vec::<String>::new());
        assert_eq!(found("ww:budget", true), ["budget.md", "budget plan"]);

        let q = |text: &str| Query::parse_on(text, today());
        assert!(q("content:x").reads_text(false));
        assert!(q("a !<b|content:x>").reads_text(false));
        assert!(q("a !<b|content:x>").excludes_text());
        assert!(!q("!a content:x").excludes_text() && !q("!<!content:x>").excludes_text());
        assert!(q("a").reads_text(true) && !q("a").reads_text(false));
        assert!(!q("*.txt ww:a case:b x\\ regex:c ext:txt").reads_text(true));

        let item = Item {
            name: "a.txt",
            lower: "a.txt",
            kind: Kind::File,
            size: None,
            modified_ms: None,
            created_ms: None,
            attributes: 0,
            path: &|| PathBuf::from("a.txt"),
        };
        assert!(q("ext:txt a").matches(&item, true, || panic!("not needed")));
        assert!(!q("ext:pdf content:x").matches(&item, true, || panic!("not needed")));
        assert!(!q("content:x ext:pdf").matches(&item, true, || panic!("not needed")));
    }

    #[test]
    fn generated_terms_are_understood() {
        let q = Query::parse_on(
            "\"my file\" 보고서 EXT:PDF,.docx size:>=1.5gb modified:2024 content:\"예산 계획\" type:file \"ext:x\"",
            today(),
        );
        assert_eq!(q.words(), ["my file", "보고서", "ext:x"]);
        let q = Query::parse_on("size:1mb..2mb modified:..2024-03 size:<=3k modified:2026-11-01..2026-11-30", today());
        assert!(q.words().is_empty());
    }

    #[test]
    fn wildcards_take_little_time() {
        let started = Instant::now();
        let name = "a".repeat(255);
        assert!(!Query::parse_on(&format!("{}b", "a*".repeat(100)), today()).matches_name(&name));
        assert!(!Query::parse_on(&format!("{}b", "*?".repeat(100)), today()).matches_name(&name));
        assert!(!Query::parse_on(&format!("regex:{}b", "(a*)*".repeat(20)), today()).matches_name(&name));
        assert!(started.elapsed() < Duration::from_secs(1));
    }
}
