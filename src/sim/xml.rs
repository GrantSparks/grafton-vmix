//! Reading and editing the vMix XML state document in place.
//!
//! The simulator edits the captured document in place, so every byte it does
//! not change is served exactly as captured. [`Served`] holds the document:
//! its text, and the index of its elements that one scanner, [`scan`], built
//! from it. The scanner walks the markup: start, end and self-closing tags,
//! comments, and attribute values in either quote. Every read and write
//! finds what it names through that index. An element is found by its place
//! under its parent, from the root `<vmix>`, and an attribute by walking its
//! start tag's `name="value"` pairs, so a write lands only where a read
//! looks.
//!
//! A document is checked when it is first served, and every write keeps what
//! was checked: it scans the text it makes and keeps it only when the scanner
//! reads it to its end and no bus or overlay names an input it does not
//! list. Every write takes text as it is and escapes it. Every write reports
//! whether it applied; one that did not leaves the document unchanged.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::ops::Range;

use super::DocumentError;

/// The overlay channels a vMix document lists.
pub(super) const OVERLAY_CHANNELS: u32 = 16;

/// Escape text for an XML attribute value or element content.
///
/// An XML parser normalises a raw line break or tab in an attribute to a
/// space, so carriage return, line feed and tab are written as character
/// references, which it keeps. A parsed title then equals the one that was
/// set.
pub(super) fn escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
        .replace('\r', "&#13;")
        .replace('\n', "&#10;")
        .replace('\t', "&#9;")
}

/// Decode the five predefined entities and character references in `text`,
/// the inverse of [`escape`]. Anything else that starts with `&` is kept as
/// it is.
pub(super) fn unescape(text: &str) -> String {
    let mut decoded = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find('&') {
        decoded.push_str(&rest[..start]);
        rest = &rest[start..];
        let entity = rest
            .find(';')
            .and_then(|end| Some((decode_entity(&rest[1..end])?, end)));
        match entity {
            Some((character, end)) => {
                decoded.push(character);
                rest = &rest[end + 1..];
            }
            None => {
                decoded.push('&');
                rest = &rest[1..];
            }
        }
    }
    decoded.push_str(rest);
    decoded
}

/// The character entity `name` stands for, as in `amp` or `#x2713`.
fn decode_entity(name: &str) -> Option<char> {
    let code = match name {
        "amp" => return Some('&'),
        "lt" => return Some('<'),
        "gt" => return Some('>'),
        "quot" => return Some('"'),
        "apos" => return Some('\''),
        _ => match name.strip_prefix("#x").or_else(|| name.strip_prefix("#X")) {
            Some(hex) => u32::from_str_radix(hex, 16).ok()?,
            None => name.strip_prefix('#')?.parse().ok()?,
        },
    };
    char::from_u32(code)
}

// The scanner.

/// An element of a scanned document, as byte ranges of the document's text.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Element {
    /// Its name.
    name: Range<usize>,
    /// Its start tag from the end of its name to the `>` or `/>` that closes
    /// the tag: whitespace and the `name="value"` pairs.
    attributes: Range<usize>,
    /// What lies between its start and end tags; `None` when its start tag
    /// closes it.
    content: Option<Range<usize>>,
    /// The whole element, from its start tag's `<` to the `>` that ends it.
    whole: Range<usize>,
    /// Where its parent is among the scanned elements; `None` for the root.
    parent: Option<usize>,
}

/// What follows a position inside a start tag.
enum Next {
    /// An attribute: its name, its value inside its quotes, and the position
    /// after the closing quote.
    Attribute {
        name: Range<usize>,
        value: Range<usize>,
        next: usize,
    },
    /// The end of the attributes, at this position: the `>` or `/>` that
    /// closes the tag, or the end of the text.
    End(usize),
}

/// Whether `character` is XML whitespace: a space, a tab, a carriage return
/// or a line feed.
fn is_space(character: char) -> bool {
    matches!(character, ' ' | '\t' | '\r' | '\n')
}

/// The first position at or after `at` in `text` that is not whitespace.
fn skip_space(text: &str, at: usize) -> usize {
    text[at..]
        .find(|character| !is_space(character))
        .map_or(text.len(), |offset| at + offset)
}

/// The end of the element or attribute name that starts at `at` in `text`:
/// `at` itself when no name starts there.
fn name_end(text: &str, at: usize) -> usize {
    let rest = &text[at..];
    if rest
        .starts_with(|character: char| character.is_ascii_digit() || matches!(character, '-' | '.'))
    {
        return at;
    }
    rest.find(|character: char| {
        !(character.is_alphanumeric() || matches!(character, '_' | '-' | '.' | ':'))
    })
    .map_or(text.len(), |offset| at + offset)
}

/// Read what follows `at` inside a start tag in `text`: `None` when it is
/// not an attribute, written `name="value"` or `name='value'` after
/// whitespace, or the end of the attributes.
fn next_attribute(text: &str, at: usize) -> Option<Next> {
    let start = skip_space(text, at);
    let rest = &text[start..];
    if rest.is_empty() || rest.starts_with('>') || rest.starts_with("/>") {
        return Some(Next::End(start));
    }
    // Whitespace separates an attribute from what precedes it.
    if start == at {
        return None;
    }
    let name = start..name_end(text, start);
    if name.is_empty() {
        return None;
    }
    let equals = skip_space(text, name.end);
    if !text[equals..].starts_with('=') {
        return None;
    }
    let open = skip_space(text, equals + 1);
    let quote = text[open..]
        .chars()
        .next()
        .filter(|quote| matches!(quote, '"' | '\''))?;
    let value_start = open + 1;
    let value_end = value_start + text[value_start..].find(quote)?;
    Some(Next::Attribute {
        name,
        value: value_start..value_end,
        next: value_end + 1,
    })
}

/// Scan `text` and return its elements in document order, the root first:
/// one root element, with nothing but whitespace and comments around it.
/// `None` when the scanner cannot walk it to its end: a tag, comment or
/// quote left open, an end tag that does not match the open element,
/// attributes other than `name="value"` or `name='value'` pairs after
/// whitespace, text or a second element outside the root, or markup it does
/// not read, such as a CDATA section, a processing instruction or a document
/// type declaration.
fn scan(text: &str) -> Option<Vec<Element>> {
    let mut elements: Vec<Element> = Vec::new();
    let mut open: Vec<usize> = Vec::new();
    let mut at = 0;
    loop {
        let markup = text[at..]
            .find('<')
            .map_or(text.len(), |offset| at + offset);
        if open.is_empty() && !text[at..markup].chars().all(is_space) {
            return None;
        }
        if markup == text.len() {
            break;
        }
        let rest = &text[markup..];
        at = if let Some(comment) = rest.strip_prefix("<!--") {
            markup + "<!--".len() + comment.find("-->")? + "-->".len()
        } else if rest.starts_with("</") {
            let element = &mut elements[open.pop()?];
            let name = markup + 2..name_end(text, markup + 2);
            if text[name.clone()] != text[element.name.clone()] {
                return None;
            }
            let close = skip_space(text, name.end);
            if !text[close..].starts_with('>') {
                return None;
            }
            if let Some(content) = &mut element.content {
                content.end = markup;
            }
            element.whole.end = close + 1;
            close + 1
        } else {
            if open.is_empty() && !elements.is_empty() {
                return None;
            }
            let name = markup + 1..name_end(text, markup + 1);
            if name.is_empty() {
                return None;
            }
            let mut cursor = name.end;
            let end = loop {
                match next_attribute(text, cursor)? {
                    Next::Attribute { next, .. } => cursor = next,
                    Next::End(end) => break end,
                }
            };
            let closed = text[end..].starts_with("/>");
            if !closed && !text[end..].starts_with('>') {
                return None;
            }
            let tag_end = end + if closed { 2 } else { 1 };
            let parent = open.last().copied();
            if !closed {
                open.push(elements.len());
            }
            elements.push(Element {
                attributes: name.end..end,
                name,
                content: (!closed).then_some(tag_end..tag_end),
                whole: markup..tag_end,
                parent,
            });
            tag_end
        };
    }
    (open.is_empty() && !elements.is_empty()).then_some(elements)
}

/// The `name="value"` pairs of `attributes`, a start tag's text after its
/// name, as the byte ranges of each name and of each value inside its
/// quotes. The walk stops at the end of the pairs, or at the first that is
/// not well-formed.
fn pairs(attributes: &str) -> impl Iterator<Item = (Range<usize>, Range<usize>)> + '_ {
    let mut at = 0;
    std::iter::from_fn(move || match next_attribute(attributes, at)? {
        Next::Attribute { name, value, next } => {
            at = next;
            Some((name, value))
        }
        Next::End(_) => None,
    })
}

/// The byte range of the value of attribute `key` in `attributes`, inside
/// its quotes: the first attribute with exactly that name.
fn value_range(attributes: &str, key: &str) -> Option<Range<usize>> {
    pairs(attributes)
        .find(|(name, _)| &attributes[name.clone()] == key)
        .map(|(_, value)| value)
}

/// The value of attribute `key` in `attributes`, a start tag's text after
/// its name, as written: entities are not decoded.
fn raw_attr<'a>(attributes: &'a str, key: &str) -> Option<&'a str> {
    value_range(attributes, key).map(|value| &attributes[value])
}

// The served document.

/// The state document the simulator serves: its text, which starts with
/// `<vmix>` and ends in CRLF, and the index of its elements the scanner
/// built from that text.
///
/// [`Served::new`] is the only way to make one, and every write keeps what
/// it checks: the scanner reads the text to its end, and Program, Preview,
/// every occupied overlay and every bus of another mix name an input the
/// document lists. A read therefore finds what it names or finds it absent:
/// `None` and `false` mean that and nothing else.
#[derive(Clone)]
pub(super) struct Served {
    /// The document as it is served.
    text: String,
    /// Its elements in document order, the root first, as [`scan`] finds
    /// them in `text`.
    elements: Vec<Element>,
}

impl Served {
    /// `text` as the simulator serves it: without a byte order mark or
    /// surrounding whitespace, and ending in CRLF. It must start with
    /// `<vmix>`, and its markup must be one the scanner reads to its end, so
    /// that every later read and write finds what it looks for. Program,
    /// Preview, every occupied overlay and every bus of another mix must
    /// name an input the document lists, as in every captured document. An
    /// output need not: vMix served rows that name no listed input
    /// (`output2-mix-sweep` in `output-parameters-20261208`).
    pub(super) fn new(text: &str) -> Result<Self, DocumentError> {
        let text = text.trim_start_matches('\u{feff}').trim();
        if !text.starts_with("<vmix>") {
            return Err(DocumentError::NotState);
        }
        let text = format!("{text}\r\n");
        let elements = scan(&text).ok_or(DocumentError::Unreadable)?;
        let served = Self { text, elements };
        match served.unlisted_reference() {
            Some(reference) => Err(DocumentError::UnlistedInput(reference)),
            None => Ok(served),
        }
    }

    /// The document as it is served, ending in CRLF.
    pub(super) fn text(&self) -> &str {
        &self.text
    }

    /// The name of `element`.
    fn name(&self, element: usize) -> &str {
        &self.text[self.elements[element].name.clone()]
    }

    /// The text of `element`'s start tag after its name.
    fn attributes(&self, element: usize) -> &str {
        &self.text[self.elements[element].attributes.clone()]
    }

    /// Attribute `key` of `element`, with its entities decoded.
    fn attr(&self, element: usize, key: &str) -> Option<String> {
        raw_attr(self.attributes(element), key).map(unescape)
    }

    /// The byte range in the document of the value of attribute `key` of
    /// `element`, inside its quotes.
    fn value_range(&self, element: usize, key: &str) -> Option<Range<usize>> {
        let offset = self.elements[element].attributes.start;
        value_range(self.attributes(element), key)
            .map(|value| offset + value.start..offset + value.end)
    }

    /// What lies between `element`'s start and end tags, child markup
    /// included: nothing when its start tag closes it.
    fn content(&self, element: usize) -> &str {
        self.elements[element]
            .content
            .clone()
            .map_or("", |content| &self.text[content])
    }

    /// The text of `element` and its descendants without their tags or
    /// comments, entities not decoded.
    fn string_value(&self, element: usize) -> String {
        let Some(content) = self.elements[element].content.clone() else {
            return String::new();
        };
        let end = self.elements[element].whole.end;
        let mut tags: Vec<Range<usize>> = Vec::new();
        for descendant in &self.elements[element + 1..] {
            if descendant.whole.start >= end {
                break;
            }
            match &descendant.content {
                Some(inside) => {
                    tags.push(descendant.whole.start..inside.start);
                    tags.push(inside.end..descendant.whole.end);
                }
                None => tags.push(descendant.whole.clone()),
            }
        }
        tags.sort_by_key(|tag| tag.start);
        let mut value = String::new();
        let mut at = content.start;
        for tag in tags {
            value.push_str(&self.text[at..tag.start]);
            at = tag.end;
        }
        value.push_str(&self.text[at..content.end]);
        // The scanner walked every comment to its end.
        while let Some(start) = value.find("<!--") {
            let stop = value[start..]
                .find("-->")
                .map_or(value.len(), |offset| start + offset + "-->".len());
            value.replace_range(start..stop, "");
        }
        value
    }

    /// The end of `element`'s start tag before the whitespace and the `>`
    /// or `/>` that close it.
    fn opening_end(&self, element: usize) -> usize {
        let element = &self.elements[element];
        let opening = &self.text[element.whole.start..element.attributes.end];
        element.whole.start + opening.trim_end_matches(is_space).len()
    }

    /// The children of `parent`, in document order.
    fn children(&self, parent: usize) -> impl Iterator<Item = usize> + '_ {
        let end = self.elements[parent].whole.end;
        (parent + 1..self.elements.len())
            .take_while(move |&element| self.elements[element].whole.start < end)
            .filter(move |&element| self.elements[element].parent == Some(parent))
    }

    /// The children named `name` of `parent`, in document order: none
    /// without a parent.
    fn children_named<'s>(
        &'s self,
        parent: Option<usize>,
        name: &'s str,
    ) -> impl Iterator<Item = usize> + 's {
        parent
            .into_iter()
            .flat_map(move |parent| self.children(parent))
            .filter(move |&child| self.name(child) == name)
    }

    /// The element at `path` under the root `<vmix>`, each step the first
    /// child of that name: the root itself for an empty path.
    fn find(&self, path: &[&str]) -> Option<usize> {
        let root = (self.name(0) == "vmix").then_some(0)?;
        path.iter().try_fold(root, |parent, name| {
            self.children_named(Some(parent), name).next()
        })
    }

    /// The input elements the document lists, in document order.
    fn input_elements(&self) -> impl Iterator<Item = usize> + '_ {
        self.children_named(self.find(&["inputs"]), "input")
    }

    /// The element of the first input numbered `number`.
    fn find_input(&self, number: u32) -> Option<usize> {
        let number = number.to_string();
        self.input_elements()
            .find(|&input| self.attr(input, "number").as_deref() == Some(number.as_str()))
    }

    /// The element of overlay channel `channel`.
    fn find_overlay(&self, channel: u32) -> Option<usize> {
        let channel = channel.to_string();
        self.children_named(self.find(&["overlays"]), "overlay")
            .find(|&overlay| self.attr(overlay, "number").as_deref() == Some(channel.as_str()))
    }

    /// The `<text>` field `name` of input `number`.
    fn text_field(&self, number: u32, name: &str) -> Option<usize> {
        self.children_named(Some(self.find_input(number)?), "text")
            .find(|&field| self.attr(field, "name").as_deref() == Some(name))
    }
}

// Editing.

/// A change to the document: a byte range and the text that replaces it.
type Edit = (Range<usize>, String);

impl Served {
    /// Apply the edits `plan` finds in the document, which must not overlap:
    /// all of them, or none. The text they make replaces the document only
    /// when [`Served::new`] would serve it as it is: when the scanner reads
    /// it to its end and no bus or overlay names an input it does not list.
    /// Report whether it did; when it did not, `plan` found no edits or
    /// their text was refused, and the document is unchanged.
    fn edit(&mut self, plan: impl FnOnce(&Self) -> Option<Vec<Edit>>) -> bool {
        let Some(mut edits) = plan(self) else {
            return false;
        };
        edits.sort_by_key(|(range, _)| range.start);
        let mut text = String::with_capacity(self.text.len());
        let mut at = 0;
        for (range, replacement) in edits {
            let Some(kept) = self.text.get(at..range.start) else {
                return false;
            };
            text.push_str(kept);
            text.push_str(&replacement);
            at = range.end;
        }
        let Some(rest) = self.text.get(at..) else {
            return false;
        };
        text.push_str(rest);
        let Some(elements) = scan(&text) else {
            return false;
        };
        let edited = Self { text, elements };
        if edited.unlisted_reference().is_some() {
            return false;
        }
        *self = edited;
        true
    }

    /// The edit that makes `value`, escaped, the content of `element`. A
    /// self-closing element gains an end tag: `<text name="a" />` becomes
    /// `<text name="a">value</text>`.
    fn fill(&self, element: usize, value: &str) -> Edit {
        let value = escape(value);
        match &self.elements[element].content {
            Some(content) => (content.clone(), value),
            None => (
                self.opening_end(element)..self.elements[element].whole.end,
                format!(">{value}</{}>", self.name(element)),
            ),
        }
    }

    /// The edit that makes `value`, escaped, the value of attribute `key` of
    /// `element`: `None` for an element without the attribute.
    fn assign(&self, element: usize, key: &str, value: &str) -> Option<Edit> {
        Some((self.value_range(element, key)?, escape(value)))
    }

    /// The edit that empties `element`, closing it in its start tag as vMix
    /// writes an empty overlay channel, `<overlay number="1" />`. An element
    /// that is already self-closing is left as it is.
    fn empty(&self, element: usize) -> Edit {
        let end = self.elements[element].whole.end;
        match self.elements[element].content {
            Some(_) => (self.opening_end(element)..end, " />".to_owned()),
            None => (end..end, String::new()),
        }
    }
}

// The document's elements.

/// `True` or `False` as a boolean; `None` for anything else.
fn parse_flag(value: Option<&str>) -> Option<bool> {
    match value {
        Some("True") => Some(true),
        Some("False") => Some(false),
        _ => None,
    }
}

/// `value` as the document writes a boolean: `True` or `False`.
pub(super) fn boolean(value: bool) -> &'static str {
    if value { "True" } else { "False" }
}

impl Served {
    /// The text of the root's element `name`: what lies between its start
    /// and end tags, child markup included, and nothing when its start tag
    /// closes it.
    fn element(&self, name: &str) -> Option<&str> {
        Some(self.content(self.find(&[name])?))
    }

    /// Whether the root has an element `name`.
    pub(super) fn has_element(&self, name: &str) -> bool {
        self.find(&[name]).is_some()
    }

    /// Make `value` the text of the root's element `name`, preserving the
    /// rest verbatim. A document without the element is left unchanged, and
    /// the result is false.
    pub(super) fn put_element(&mut self, name: &str, value: &str) -> bool {
        self.edit(|document| Some(vec![document.fill(document.find(&[name])?, value)]))
    }

    /// The value of a `True`/`False` element of the root, such as
    /// `fadeToBlack`: `None` when the element is missing or holds anything
    /// else.
    pub(super) fn flag(&self, name: &str) -> Option<bool> {
        parse_flag(self.element(name))
    }

    /// The input on Program, if the document names one.
    pub(super) fn program(&self) -> Option<u32> {
        self.bus("active")
    }

    /// The input on Preview, if the document names one.
    pub(super) fn preview(&self) -> Option<u32> {
        self.bus("preview")
    }

    /// The input number in the root's element `name`, if it holds one.
    fn bus(&self, name: &str) -> Option<u32> {
        self.element(name)?.parse().ok()
    }

    /// The first bus or overlay of the document that names an input it does
    /// not list, described for an error message: Program, Preview, the
    /// overlay channels in order, then the buses of the other mixes in
    /// document order. A bus or overlay that is missing, empty or not a
    /// number names none.
    ///
    /// The rows of `<outputs>` are not held to that: vMix writes rows that
    /// name no listed input, as `SetOutput2 Value=Mix&Mix=256` left
    /// `source="Input" inputNumber="197"` in a document of 22 inputs
    /// (`output2-mix-sweep` in `output-parameters-20261208`), and a row
    /// keeps its number when its input is removed (`output2-removed` in
    /// `added-inputs-20261208`).
    fn unlisted_reference(&self) -> Option<String> {
        let listed = |number: u32| self.find_input(number).is_some();
        if let Some(number) = self.program().filter(|&number| !listed(number)) {
            return Some(format!("<active> names input {number}"));
        }
        if let Some(number) = self.preview().filter(|&number| !listed(number)) {
            return Some(format!("<preview> names input {number}"));
        }
        (1..=OVERLAY_CHANNELS)
            .find_map(|channel| {
                let number = self.overlay(channel).filter(|&number| !listed(number))?;
                Some(format!("overlay {channel} names input {number}"))
            })
            .or_else(|| {
                let (mix, bus, number) = self
                    .mix_inputs()
                    .into_iter()
                    .find(|&(_, _, number)| !listed(number))?;
                Some(format!(
                    "<{}> of mix {mix} names input {number}",
                    bus.element()
                ))
            })
    }

    /// Whether the root has both elements a take writes, `<active>` for
    /// Program and `<preview>` for Preview.
    pub(super) fn has_buses(&self) -> bool {
        self.has_element("active") && self.has_element("preview")
    }

    /// Put `input` on Program. A document without `<active>`, or one that
    /// does not list `input`, is left unchanged, and the result is false.
    pub(super) fn set_program(&mut self, input: u32) -> bool {
        self.edit(|document| Some(vec![document.on_bus("active", input)?]))
    }

    /// Put `input` on Preview. A document without `<preview>`, or one that
    /// does not list `input`, is left unchanged, and the result is false.
    pub(super) fn set_preview(&mut self, input: u32) -> bool {
        self.edit(|document| Some(vec![document.on_bus("preview", input)?]))
    }

    /// Put `program` on Program and `preview` on Preview. A document without
    /// either element, or one that does not list both inputs, is left
    /// unchanged, and the result is false.
    pub(super) fn set_buses(&mut self, program: u32, preview: u32) -> bool {
        self.edit(|document| {
            Some(vec![
                document.on_bus("active", program)?,
                document.on_bus("preview", preview)?,
            ])
        })
    }

    /// The edit that puts `input` on the bus the root's element `name`
    /// holds, `active` or `preview`: `None` for a document without the
    /// element. An edit that puts an input the document does not list there
    /// is refused, as every edit is that leaves a bus naming one.
    fn on_bus(&self, name: &str, input: u32) -> Option<Edit> {
        Some(self.fill(self.find(&[name])?, &input.to_string()))
    }
}

/// A bus of a mix.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Bus {
    /// What the mix shows: its `<active>`.
    Program,
    /// Its `<preview>`.
    Preview,
}

impl Bus {
    /// The element that holds the bus's input.
    fn element(self) -> &'static str {
        match self {
            Self::Program => "active",
            Self::Preview => "preview",
        }
    }

    /// That element as a record of a document without it names it.
    pub(super) fn an_element(self) -> &'static str {
        match self {
            Self::Program => "an active element",
            Self::Preview => "a preview element",
        }
    }
}

impl Served {
    /// The root's `<mix>` elements, in document order: the mixes other than
    /// the main one, as
    /// `<mix number="2"><preview>1</preview><active>2</active></mix>` in
    /// the documents of `bus-inputs-20261208`.
    fn mix_elements(&self) -> impl Iterator<Item = usize> + '_ {
        self.children_named(self.find(&[]), "mix")
    }

    /// The element that holds `bus` of the mix numbered `mix`.
    fn mix_bus(&self, mix: u32, bus: Bus) -> Option<usize> {
        let number = mix.to_string();
        let mix = self
            .mix_elements()
            .find(|&mix| self.attr(mix, "number").as_deref() == Some(number.as_str()));
        self.children_named(mix, bus.element()).next()
    }

    /// The numbers of the mixes the document lists besides the main one, in
    /// document order.
    pub(super) fn mixes(&self) -> Vec<u32> {
        self.mix_elements()
            .filter_map(|mix| self.attr(mix, "number")?.parse().ok())
            .collect()
    }

    /// Whether the document lists `bus` of the mix numbered `mix`.
    pub(super) fn has_mix_bus(&self, mix: u32, bus: Bus) -> bool {
        self.mix_bus(mix, bus).is_some()
    }

    /// The input on `bus` of the mix numbered `mix`, if the document names
    /// one.
    pub(super) fn mix_input(&self, mix: u32, bus: Bus) -> Option<u32> {
        self.content(self.mix_bus(mix, bus)?).parse().ok()
    }

    /// Every bus of the mixes besides the main one that names an input, in
    /// document order, Program before Preview: the mix's number, the bus and
    /// the input.
    pub(super) fn mix_inputs(&self) -> Vec<(u32, Bus, u32)> {
        self.mixes()
            .into_iter()
            .flat_map(|mix| [Bus::Program, Bus::Preview].map(|bus| (mix, bus)))
            .filter_map(|(mix, bus)| Some((mix, bus, self.mix_input(mix, bus)?)))
            .collect()
    }

    /// Put `input` on `bus` of the mix numbered `mix`. A document without
    /// that bus, or one that does not list `input`, is left unchanged, and
    /// the result is false.
    pub(super) fn set_mix_input(&mut self, mix: u32, bus: Bus, input: u32) -> bool {
        self.edit(|document| {
            Some(vec![
                document.fill(document.mix_bus(mix, bus)?, &input.to_string()),
            ])
        })
    }

    /// Record `path` as the document's preset: the text of the root's
    /// `<preset>`, or a new `<preset>` before `<inputs>` when there is none.
    /// A document with neither is left unchanged, and the result is false.
    pub(super) fn put_preset(&mut self, path: &str) -> bool {
        self.edit(|document| {
            let edit = match document.find(&["preset"]) {
                Some(preset) => document.fill(preset, path),
                None => {
                    let at = document.elements[document.find(&["inputs"])?].whole.start;
                    (at..at, format!("<preset>{}</preset>", escape(path)))
                }
            };
            Some(vec![edit])
        })
    }
}

/// What an `XMLTEXT` query reads from the document.
pub(super) struct XmlText {
    /// The text, as written in the document, entities not decoded.
    pub(super) text: String,
    /// Whether the element it was read from has child elements, so that the
    /// text is that of its descendants without their markup.
    pub(super) nested: bool,
}

impl Served {
    /// The text an `XMLTEXT` query for `path` reads: an input attribute, as
    /// `vmix/inputs/input[1]/@title` names the title of the first input
    /// listed, or the text of an element of the root, as `vmix/version`.
    ///
    /// No capture reads an element that has child elements. Its text is
    /// that of its descendants without their markup, comments left out: the
    /// XPath string-value. That vMix answers so is an inference, not a
    /// capture. A text-only element is read as written.
    pub(super) fn xmltext(&self, path: &str) -> Option<XmlText> {
        let path = path.strip_prefix("vmix/")?;
        if let Some(selector) = path.strip_prefix("inputs/input[") {
            let (position, attribute) = selector.split_once("]/@")?;
            let position = position.parse::<usize>().ok()?.checked_sub(1)?;
            let input = self.input_elements().nth(position)?;
            return raw_attr(self.attributes(input), attribute).map(|text| XmlText {
                text: text.to_owned(),
                nested: false,
            });
        }
        let element = self.find(&[path])?;
        let nested = self.children(element).next().is_some();
        let text = if nested {
            self.string_value(element)
        } else {
            self.content(element).to_owned()
        };
        Some(XmlText { text, nested })
    }
}

// Inputs.

/// An input the document lists, as its start tag records it: the attributes
/// that tell inputs apart, with their entities decoded. Each is the first
/// attribute of its name, and `None` when the tag has none; the number is
/// `None` too when it is not one.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct InputRow {
    /// Its `number`.
    pub(super) number: Option<u32>,
    /// Its `key`.
    pub(super) key: Option<String>,
    /// Its `type`.
    pub(super) kind: Option<String>,
    /// Its `title`.
    pub(super) title: Option<String>,
    /// Its `shortTitle`.
    pub(super) short_title: Option<String>,
}

/// The highest number among `inputs`, or 0.
pub(super) fn highest_number(inputs: &[InputRow]) -> u32 {
    inputs
        .iter()
        .filter_map(|input| input.number)
        .max()
        .unwrap_or(0)
}

impl Served {
    /// The row of the input element `input`, read in one walk of its start
    /// tag.
    fn input_row(&self, input: usize) -> InputRow {
        let attributes = self.attributes(input);
        let mut row = InputRow::default();
        let mut number = None;
        for (name, value) in pairs(attributes) {
            let field = match &attributes[name] {
                "number" => &mut number,
                "key" => &mut row.key,
                "type" => &mut row.kind,
                "title" => &mut row.title,
                "shortTitle" => &mut row.short_title,
                _ => continue,
            };
            if field.is_none() {
                *field = Some(unescape(&attributes[value]));
            }
        }
        row.number = number.and_then(|number| number.parse().ok());
        row
    }

    /// Every input the document lists, in document order.
    pub(super) fn inputs(&self) -> Vec<InputRow> {
        self.input_elements()
            .map(|input| self.input_row(input))
            .collect()
    }

    /// The first input numbered `number`.
    pub(super) fn input(&self, number: u32) -> Option<InputRow> {
        self.find_input(number).map(|input| self.input_row(input))
    }

    /// Attribute `key` of input `number`, with its entities decoded.
    pub(super) fn input_attr(&self, number: u32, key: &str) -> Option<String> {
        self.attr(self.find_input(number)?, key)
    }

    /// The value of boolean attribute `key` of input `number`: `None` when
    /// the input or the attribute is missing or holds anything else.
    pub(super) fn input_flag(&self, number: u32, key: &str) -> Option<bool> {
        parse_flag(self.input_attr(number, key).as_deref())
    }

    /// The numbers of the inputs whose boolean attribute `key` is `True`, in
    /// document order. An input without a number is left out.
    pub(super) fn flagged_inputs(&self, key: &str) -> Vec<u32> {
        self.input_elements()
            .filter(|&input| parse_flag(self.attr(input, key).as_deref()) == Some(true))
            .filter_map(|input| self.attr(input, "number")?.parse().ok())
            .collect()
    }

    /// The number of the first input whose key is `key`, as written.
    pub(super) fn input_with_key(&self, key: &str) -> Option<u32> {
        self.inputs()
            .into_iter()
            .find(|input| input.key.as_deref() == Some(key))
            .and_then(|input| input.number)
    }
}

/// What an `Input` value names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Named {
    /// Preview: the value reads as the number 0.
    Preview,
    /// Program: the value reads as the number -1.
    Program,
    /// The input with this number.
    Input(u32),
}

/// The number `value` reads as, as .NET's `int.TryParse` reads one: ASCII
/// digits behind a plus sign, a minus sign or neither, with white space
/// before and after, within the range of an `i32`. The white space is U+0009
/// to U+000D and the space.
///
/// `output-parameters-20261208` sent each spelling as the `Input` of
/// `SetOutput2 Value=Input`, with output 2 on MultiView so that a request
/// that reads no number leaves another row than one that reads 0 or 1. `+1`,
/// `01`, ` 1`, `1 ` and `1` behind a tab, a line feed, a vertical tab, a form
/// feed or a carriage return, or before a tab, each named input 1; `00`,
/// `-0` and `+0` read as 0, and `-01` and `-1` between spaces as -1. `1`
/// behind a no-break space, `1.0`, `1.5`, `2.5`, `1e0`, `0x1`, `&H1`, `(1)`,
/// a full-width `１` and `1x` read as no number: each left the output on
/// MultiView. In
/// `added-inputs-20261208` `2147483648`, one past the largest `i32`, read as
/// no number either: it named the input titled so
/// (`title-past-largest-number`). The `Mix` of a `SetOutput…` function is
/// read the same way (`output2-mix-plus`, `output2-mix-leading-zero`,
/// `output2-mix-leading-space`, `output2-mix-trailing-space`).
pub(super) fn int32(value: &str) -> Option<i32> {
    let text = value.trim_matches(|character| matches!(character, '\u{9}'..='\u{d}' | ' '));
    let digits = text.strip_prefix(['+', '-']).unwrap_or(text);
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

/// The 32 hexadecimal digits of the GUID `value` writes, in lower case, as
/// .NET's `Guid.TryParse` reads one: `None` for any other text.
///
/// `output-parameters-20261208` named input 1 by its key in each of these
/// spellings, as the `Input` of `SetOutput2 Value=Input`: as vMix writes it,
/// `4d08c3c4-dfd4-49db-9cf0-6712760c87f8` (`output2-input-key`); in upper
/// case (`output2-input-key-other-case`); without hyphens
/// (`output2-input-key-without-hyphens`); in braces and in parentheses
/// (`output2-input-key-in-braces`, `output2-input-key-in-parentheses`); as
/// `{0x4d08c3c4,0xdfd4,0x49db,{0x9c,0xf0,0x67,0x12,0x76,0x0c,0x87,0xf8}}`
/// (`output2-input-key-hexadecimal-fields`); and with white space around
/// it, which is any Unicode white space: a space before or after, a tab or a
/// no-break space before (`output2-input-key-leading-space`,
/// `output2-input-key-trailing-space`, `output2-input-key-leading-tab`,
/// `output2-input-key-leading-no-break-space`). No capture writes a field
/// of the last spelling in fewer digits than the field holds, so only the
/// whole fields read as a GUID here.
fn guid(value: &str) -> Option<String> {
    let text = value.trim();
    let hex = |digits: &str, length: usize| {
        (digits.len() == length && digits.bytes().all(|byte| byte.is_ascii_hexdigit()))
            .then(|| digits.to_ascii_lowercase())
    };
    let hyphenated = |text: &str| {
        let fields: Vec<&str> = text.split('-').collect();
        let lengths = [8, 4, 4, 4, 12];
        (fields.len() == lengths.len())
            .then(|| {
                fields
                    .iter()
                    .zip(lengths)
                    .map(|(field, length)| hex(field, length))
            })?
            .collect::<Option<String>>()
    };
    let enclosed =
        |open: char, close: char| hyphenated(text.strip_prefix(open)?.strip_suffix(close)?);
    let fields = || {
        let (leading, bytes) = text
            .strip_prefix('{')?
            .strip_suffix("}}")?
            .split_once(",{")?;
        let leading: Vec<&str> = leading.split(',').collect();
        let bytes: Vec<&str> = bytes.split(',').collect();
        if leading.len() != 3 || bytes.len() != 8 {
            return None;
        }
        let lengths = [8, 4, 4].into_iter().chain([2; 8]);
        leading
            .into_iter()
            .chain(bytes)
            .zip(lengths)
            .map(|(field, length)| hex(field.strip_prefix("0x")?, length))
            .collect::<Option<String>>()
    };
    hex(text, 32)
        .or_else(|| hyphenated(text))
        .or_else(|| enclosed('{', '}'))
        .or_else(|| enclosed('(', ')'))
        .or_else(fields)
}

impl Served {
    /// What `value` names as an `Input` in the document, if anything. vMix
    /// reads it as the first of these it can be.
    ///
    /// A [number](int32). 0 is Preview and -1 is Program, as vMix's developer
    /// documentation has it: "0 can be used for Preview and -1 for Active".
    /// `bus-inputs-20261208` shows which input each selects, in `SetVolume`,
    /// `PreviewInput`, `CutDirect`, `ActiveInput`, `AudioOn` and
    /// `OverlayInput1In`: the scenarios named `…-input-zero` acted on the
    /// input on Preview and those named `…-input-minus-one` on the input on
    /// Program. Any other number names the input with that number, or none:
    /// a number is never a key or a title. In `added-inputs-20261208` an
    /// input was titled after a later input's number, an earlier one's and a
    /// number no input had, and after `0` and `-1`, and each time the number
    /// named what it numbers (`title-later-number`, `title-earlier-number`,
    /// `title-unlisted-number`, `title-zero`, `title-minus-one`); `024` named
    /// input 24 with an input titled `024` listed before it
    /// (`title-later-number-behind-zero`).
    ///
    /// A [GUID](guid), which names the input with that key, or none: it is
    /// never a title either (`title-later-key`, `title-earlier-key` and
    /// `title-unlisted-key`, an input titled after another's key and after a
    /// key no input has). A key that is no GUID, which vMix never writes but
    /// a document written for a test may, is named by itself in either ASCII
    /// case.
    ///
    /// Anything else names the first input in document order whose title or
    /// short title it is, as written: `title-shared` named the first of two
    /// inputs with one title, `title-blank` an input titled with a single
    /// space, `title-earlier-short-title` an input by its short title though
    /// a later one had that title, and `title-earlier-long-title` an input by
    /// its title though a later one had that title and short title. In
    /// `output-parameters-20261208` the title in the other case names none
    /// (`output2-input-title-other-case`), nor does one with a space before
    /// or after it (`output2-input-title-leading-space`,
    /// `output2-input-title-trailing-space`), and an empty value names
    /// nothing (`output2-input-empty`). The client's `State::input` documents
    /// the same rules.
    pub(super) fn named(&self, value: &str) -> Option<Named> {
        if value.is_empty() {
            return None;
        }
        let list = self.inputs();
        let is = |text: &Option<String>| text.as_deref() == Some(value);
        let found = match (int32(value), guid(value)) {
            (Some(0), _) => return Some(Named::Preview),
            (Some(-1), _) => return Some(Named::Program),
            (Some(number), _) => {
                let number = u32::try_from(number).ok()?;
                list.iter().find(|input| input.number == Some(number))
            }
            (None, Some(digits)) => list
                .iter()
                .find(|input| input.key.as_deref().and_then(guid).as_ref() == Some(&digits)),
            (None, None) => {
                list.iter()
                    .find(|input| {
                        input.key.as_deref().is_some_and(|key| {
                            guid(key).is_none() && key.eq_ignore_ascii_case(value)
                        })
                    })
                    .or_else(|| {
                        list.iter()
                            .find(|input| is(&input.title) || is(&input.short_title))
                    })
            }
        };
        found.and_then(|input| input.number).map(Named::Input)
    }
}

/// The GUID-shaped key of the `index`th input key the simulator generates.
pub(super) fn generated_key(index: u64) -> String {
    format!("00000000-0000-4000-8000-{index:012x}")
}

/// An input's title and its short title. The two are one text for a Colour
/// input; a Virtual input's title is its short title behind `Virtual - `
/// (`virtual-created` in `added-inputs-20261208`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Titles {
    /// The `title` attribute, which is also the element's text.
    pub(super) title: String,
    /// The `shortTitle` attribute.
    pub(super) short: String,
}

impl Titles {
    /// One text as both.
    pub(super) fn same(title: &str) -> Self {
        Self {
            title: title.to_owned(),
            short: title.to_owned(),
        }
    }

    /// The titles of a Virtual input named `name`.
    pub(super) fn of_virtual(name: &str) -> Self {
        Self {
            title: format!("Virtual - {name}"),
            short: name.to_owned(),
        }
    }
}

/// An input element as vMix adds it: keyed `key`, of type `kind`, with
/// `titles`, and paused.
pub(super) fn input_element(key: &str, number: u32, kind: &str, titles: &Titles) -> String {
    let key = escape(key);
    let kind = escape(kind);
    let title = escape(&titles.title);
    let short = escape(&titles.short);
    format!(
        "<input key=\"{key}\" number=\"{number}\" type=\"{kind}\" title=\"{title}\" \
         shortTitle=\"{short}\" state=\"Paused\" position=\"0\" duration=\"0\" \
         loop=\"False\">{title}</input>"
    )
}

impl Served {
    /// The number of the first Blank input, which a new Colour input
    /// replaces.
    pub(super) fn first_blank(&self) -> Option<u32> {
        self.inputs()
            .into_iter()
            .find(|input| input.kind.as_deref() == Some("Blank"))
            .and_then(|input| input.number)
    }

    /// The number after the highest among the inputs, which a new input
    /// takes when it replaces none: `None` where the highest is the largest
    /// a number can be, as only a document written by hand has it.
    pub(super) fn number_after_last(&self) -> Option<u32> {
        highest_number(&self.inputs()).checked_add(1)
    }

    /// The number a new Colour input takes: that of the [first Blank
    /// input](Self::first_blank), which it replaces, or [the number after the
    /// last](Self::number_after_last).
    pub(super) fn next_colour_number(&self) -> Option<u32> {
        self.first_blank().or_else(|| self.number_after_last())
    }

    /// Put the input [`input_element`] writes for `key`, `number`, `kind` and
    /// `titles` in place of the input numbered `number`, or after the last
    /// input when none has that number. A document without an `<inputs>`
    /// element that can hold it, one with an end tag, is left unchanged, and
    /// the result is false.
    pub(super) fn place_input(
        &mut self,
        number: u32,
        key: &str,
        kind: &str,
        titles: &Titles,
    ) -> bool {
        let element = input_element(key, number, kind, titles);
        self.edit(|document| {
            let range = match document.find_input(number) {
                Some(input) => document.elements[input].whole.clone(),
                None => {
                    let end = match document.input_elements().last() {
                        Some(last) => document.elements[last].whole.end,
                        None => {
                            let inputs = document.find(&["inputs"])?;
                            document.elements[inputs].content.as_ref()?.end
                        }
                    };
                    end..end
                }
            };
            Some(vec![(range, element)])
        })
    }

    /// The numbers the inputs left by removing the input element `removed`
    /// take, by their number now: they are numbered 1, 2, 3 and so on in
    /// document order. `None` when one of them has no number.
    fn renumbering_without(&self, removed: usize) -> Option<BTreeMap<u32, u32>> {
        let mut numbers = BTreeMap::new();
        let kept = self.input_elements().filter(|&input| input != removed);
        for (index, input) in kept.enumerate() {
            let old = self.attr(input, "number")?.parse().ok()?;
            numbers.entry(old).or_insert(u32::try_from(index + 1).ok()?);
        }
        Some(numbers)
    }

    /// The numbers the inputs left by removing input `number` take, by their
    /// number now: they are numbered 1, 2, 3 and so on in document order.
    /// `None` for a document without the input, or with another input
    /// without a number.
    pub(super) fn renumbering(&self, number: u32) -> Option<BTreeMap<u32, u32>> {
        self.renumbering_without(self.find_input(number)?)
    }

    /// Remove input `number`, number the inputs left 1, 2, 3 and so on in
    /// document order, and move Program, Preview and every overlay channel
    /// that name a renumbered input to its new number: one edit, so that the
    /// inputs and the buses cannot disagree. A bus that names the removed
    /// input, or no listed input, is left as it is, and so is every row of
    /// `<outputs>`: a row kept its `inputNumber` when the input before its
    /// own was removed and when its own was (`output2-renumbered` and
    /// `output2-removed` in `added-inputs-20261208`), and so named another
    /// input afterwards. A document without the input, or with another input
    /// without a number, is left unchanged, and the result is false; so is
    /// one where a bus or an overlay would be left naming no listed input.
    pub(super) fn remove_input(&mut self, number: u32) -> bool {
        self.edit(|document| {
            let removed = document.find_input(number)?;
            let numbers = document.renumbering_without(removed)?;
            let mut edits = vec![(document.elements[removed].whole.clone(), String::new())];
            let kept = document.input_elements().filter(|&input| input != removed);
            for (index, input) in kept.enumerate() {
                edits.push((
                    document.value_range(input, "number")?,
                    (index + 1).to_string(),
                ));
            }
            let overlays = document.children_named(document.find(&["overlays"]), "overlay");
            let buses = ["active", "preview"]
                .into_iter()
                .filter_map(|name| document.find(&[name]))
                .chain(overlays);
            for bus in buses {
                let content = document.elements[bus].content.clone();
                let new = content
                    .as_ref()
                    .and_then(|content| document.text[content.clone()].parse::<u32>().ok())
                    .and_then(|old| numbers.get(&old));
                if let (Some(content), Some(new)) = (content, new) {
                    edits.push((content, new.to_string()));
                }
            }
            Some(edits)
        })
    }

    /// Set attribute `key` of input `number` to `value`. A document without
    /// the input, or an input without the attribute, is left unchanged, and
    /// the result is false.
    pub(super) fn set_attr(&mut self, number: u32, key: &str, value: &str) -> bool {
        self.edit(|document| {
            Some(vec![document.assign(
                document.find_input(number)?,
                key,
                value,
            )?])
        })
    }

    /// Give input `number` `titles`, as vMix does: its title, its short
    /// title, and its text up to any child element, which is its title
    /// (`catalog-20261123`, and `virtual-title` in `added-inputs-20261208`
    /// for a Virtual input, whose two titles differ). A self-closing input
    /// gains the text and an end tag. A document without the input, or an
    /// input without a title or a short title, is left unchanged, and the
    /// result is false.
    pub(super) fn retitle_input(&mut self, number: u32, titles: &Titles) -> bool {
        self.edit(|document| {
            let input = document.find_input(number)?;
            let text = match &document.elements[input].content {
                Some(content) => {
                    let leading = document.content(input);
                    let end = content.start + leading.find('<').unwrap_or(leading.len());
                    (content.start..end, escape(&titles.title))
                }
                None => document.fill(input, &titles.title),
            };
            Some(vec![
                document.assign(input, "title", &titles.title)?,
                document.assign(input, "shortTitle", &titles.short)?,
                text,
            ])
        })
    }

    /// Whether input `number` has a `<text>` field `name`.
    pub(super) fn has_text(&self, number: u32, name: &str) -> bool {
        self.text_field(number, name).is_some()
    }

    /// Make `value` the text of the `<text>` field `name` of input `number`.
    /// A self-closing field gains the text and an end tag. A document
    /// without the field is left unchanged, and the result is false.
    pub(super) fn set_text(&mut self, number: u32, name: &str, value: &str) -> bool {
        self.edit(|document| {
            Some(vec![
                document.fill(document.text_field(number, name)?, value),
            ])
        })
    }
}

// Audio.

impl Served {
    /// Attribute `key` of the master audio bus, `<master>` in `<audio>`,
    /// with its entities decoded.
    pub(super) fn master_attr(&self, key: &str) -> Option<String> {
        self.attr(self.find(&["audio", "master"])?, key)
    }

    /// The value of boolean attribute `key` of the master audio bus.
    pub(super) fn master_flag(&self, key: &str) -> Option<bool> {
        parse_flag(self.master_attr(key).as_deref())
    }

    /// Set attribute `key` of the master audio bus to `value`. A document
    /// without the bus, or a bus without the attribute, is left unchanged,
    /// and the result is false.
    pub(super) fn set_master_attr(&mut self, key: &str, value: &str) -> bool {
        self.edit(|document| {
            Some(vec![document.assign(
                document.find(&["audio", "master"])?,
                key,
                value,
            )?])
        })
    }

    /// Whether the document lists audio bus `letter`, such as `A`, as
    /// `<busA>` in `<audio>`.
    pub(super) fn has_bus(&self, letter: char) -> bool {
        let name = format!("bus{letter}");
        self.find(&["audio", name.as_str()]).is_some()
    }
}

// Transitions and overlays.

impl Served {
    /// The duration in milliseconds of transition button `slot`, such as
    /// `"2"`.
    pub(super) fn transition_duration(&self, slot: &str) -> Option<u64> {
        let button = self
            .children_named(self.find(&["transitions"]), "transition")
            .find(|&button| self.attr(button, "number").as_deref() == Some(slot))?;
        self.attr(button, "duration")?.parse().ok()
    }

    /// Whether the document lists overlay `channel`.
    pub(super) fn has_overlay(&self, channel: u32) -> bool {
        self.find_overlay(channel).is_some()
    }

    /// The input on overlay `channel`, if any.
    pub(super) fn overlay(&self, channel: u32) -> Option<u32> {
        self.content(self.find_overlay(channel)?).parse().ok()
    }

    /// Put `input` on overlay `channel`, or clear the channel with `None`.
    /// An empty channel closes in its start tag, as vMix writes it. A
    /// document without the channel, or one that does not list `input`, is
    /// left unchanged, and the result is false.
    pub(super) fn put_overlay(&mut self, channel: u32, input: Option<u32>) -> bool {
        self.edit(|document| {
            let overlay = document.find_overlay(channel)?;
            let edit = match input {
                Some(input) => document.fill(overlay, &input.to_string()),
                None => document.empty(overlay),
            };
            Some(vec![edit])
        })
    }
}

// Outputs.

/// The `<outputs>` element as every captured document lists it, between its
/// inputs and its overlays: the two fullscreen outputs and outputs 1 to 4,
/// each showing `Output`, the first output with its `ndi` attribute.
pub(super) const OUTPUTS: &str = "<outputs>\
    <output type=\"fullscreen\" number=\"1\" source=\"Output\" />\
    <output type=\"fullscreen\" number=\"2\" source=\"Output\" />\
    <output type=\"output\" number=\"1\" source=\"Output\" ndi=\"True\" />\
    <output type=\"output\" number=\"2\" source=\"Output\" />\
    <output type=\"output\" number=\"3\" source=\"Output\" />\
    <output type=\"output\" number=\"4\" source=\"Output\" />\
    </outputs>";

/// What an output shows, as its row in `<outputs>` records it. Every row a
/// function changed in `output-sources-20261207` and
/// `output-parameters-20261208` carries `type`, `number` and `source`, in
/// that order, and then `inputNumber` when the source is an input or `mix`
/// when it is a mix, as in
/// `<output type="output" number="2" source="Input" inputNumber="1" />`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Shown {
    /// `Output`, which every captured baseline shows on every output.
    Output,
    /// `Preview`.
    Preview,
    /// `MultiView`.
    MultiView,
    /// `Replay`.
    Replay,
    /// `Input`, with a number in `inputNumber`: an input's, or any other,
    /// since vMix writes rows that name no listed input (`output2-mix-sweep`).
    Input(u32),
    /// `Mix`, with the mix's number in `mix`.
    Mix(u32),
    /// A number where the source's name goes, and nothing after it: `Mix=-1`
    /// to `Mix=-8` left `source="39"` to `source="32"`
    /// (`output2-mix-negative-sweep`).
    Number(u32),
}

impl Shown {
    /// The sources that name neither an input nor a mix.
    pub(super) const PLAIN: [Self; 4] =
        [Self::Output, Self::Preview, Self::MultiView, Self::Replay];

    /// The row's `source`, as vMix spells it.
    pub(super) fn source(self) -> Cow<'static, str> {
        Cow::Borrowed(match self {
            Self::Output => "Output",
            Self::Preview => "Preview",
            Self::MultiView => "MultiView",
            Self::Replay => "Replay",
            Self::Input(_) => "Input",
            Self::Mix(_) => "Mix",
            Self::Number(number) => return Cow::Owned(number.to_string()),
        })
    }

    /// The attribute that follows `source` in the row, with its value: the
    /// input or the mix the source names, when it names one.
    fn names(self) -> Option<(&'static str, u32)> {
        match self {
            Self::Input(input) => Some(("inputNumber", input)),
            Self::Mix(mix) => Some(("mix", mix)),
            Self::Output | Self::Preview | Self::MultiView | Self::Replay | Self::Number(_) => None,
        }
    }
}

/// How the document records an output.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum OutputRow {
    /// It lists no such output.
    Missing,
    /// It lists the output in a row unlike the ones the captures change: one
    /// with another attribute, such as the `ndi` of the first output's row,
    /// or whose source and the attribute after it do not go together.
    Unlike,
    /// Its row shows this.
    Shows(Shown),
}

impl Served {
    /// The rows of `<outputs>`, in document order.
    fn output_rows(&self) -> impl Iterator<Item = usize> + '_ {
        self.children_named(self.find(&["outputs"]), "output")
    }

    /// The row for output `number` of type `kind`, `fullscreen` or `output`:
    /// the first with that `type` and `number`.
    fn find_output(&self, kind: &str, number: u32) -> Option<usize> {
        let number = number.to_string();
        self.output_rows().find(|&row| {
            self.attr(row, "type").as_deref() == Some(kind)
                && self.attr(row, "number").as_deref() == Some(number.as_str())
        })
    }

    /// What the `<output>` row `row` shows: `None` for a row unlike the ones
    /// the captures change, whose attributes are those [`Shown`] describes,
    /// in that order, and no other.
    fn shown(&self, row: usize) -> Option<Shown> {
        let attributes = self.attributes(row);
        let mut names = pairs(attributes).map(|(name, _)| &attributes[name]);
        let leading = ["type", "number", "source"];
        if !leading.into_iter().all(|name| names.next() == Some(name)) {
            return None;
        }
        let after = names.next();
        if names.next().is_some() {
            return None;
        }
        let source = self.attr(row, "source")?;
        let number = after.and_then(|name| self.attr(row, name)?.parse().ok());
        // The row shows the source of its name whose attribute, if it has
        // one, is the row's own.
        Shown::PLAIN
            .into_iter()
            .chain(number.map(Shown::Input))
            .chain(number.map(Shown::Mix))
            .chain(source.parse().ok().map(Shown::Number))
            .find(|shown| shown.source() == source && shown.names().map(|(name, _)| name) == after)
    }

    /// How the document records output `number` of type `kind`,
    /// `fullscreen` or `output`.
    pub(super) fn output(&self, kind: &str, number: u32) -> OutputRow {
        self.find_output(kind, number)
            .map_or(OutputRow::Missing, |row| {
                self.shown(row).map_or(OutputRow::Unlike, OutputRow::Shows)
            })
    }

    /// The inputs the rows of `<outputs>` name in `inputNumber`, in document
    /// order: none for a row without the attribute, or with one that is
    /// empty or not a number.
    pub(super) fn output_inputs(&self) -> Vec<u32> {
        self.output_rows()
            .filter_map(|row| self.attr(row, "inputNumber")?.parse().ok())
            .collect()
    }

    /// The rows of `<outputs>` as the document writes them: `None` for a
    /// document without the element.
    pub(super) fn outputs(&self) -> Option<&str> {
        self.element("outputs")
    }

    /// Make the row for output `number` of type `kind` show `shown`, as vMix
    /// writes it: the source, then the attribute that names its input or
    /// mix, and nothing of what the row showed before (`output2-sequence` in
    /// `output-sources-20261207`). A document without the row, or whose row
    /// is unlike the ones the captures change, is left unchanged, and the
    /// result is false.
    pub(super) fn put_output(&mut self, kind: &str, number: u32, shown: Shown) -> bool {
        self.edit(|document| {
            let row = document.find_output(kind, number)?;
            document.shown(row)?;
            let source = document.value_range(row, "source")?;
            // Whatever follows the source's closing quote is the attribute
            // the row no longer needs.
            let after = source.end + 1..document.opening_end(row);
            let names = shown
                .names()
                .map_or_else(String::new, |(name, value)| format!(" {name}=\"{value}\""));
            Some(vec![(source, shown.source().into_owned()), (after, names)])
        })
    }
}

/// `text` as the simulator serves it, for a test: the test fails where the
/// simulator would refuse it.
#[cfg(test)]
pub(super) fn served(text: &str) -> Served {
    Served::new(text).unwrap_or_else(|error| panic!("{error}: {text}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The text of [`Served::xmltext`] alone.
    fn xmltext(document: &Served, path: &str) -> Option<String> {
        document.xmltext(path).map(|read| read.text)
    }

    const XML: &str = "<vmix><inputs>\
        <input key=\"a\" number=\"1\" type=\"Colour\" title=\"A\" shortTitle=\"A\" volume=\"100\">A</input>\
        <input key=\"b\" number=\"2\" type=\"Blank\" title=\"B\" shortTitle=\"B\" />\
        </inputs><overlays><overlay number=\"1\" /><overlay number=\"2\">1</overlay></overlays>\
        <preview>2</preview><active>1</active><fadeToBlack>False</fadeToBlack></vmix>";

    #[test]
    fn buses_and_flags_read_their_elements() {
        let mut xml = served(XML);
        assert_eq!((xml.program(), xml.preview()), (Some(1), Some(2)));
        assert!(xml.set_program(2));
        assert!(xml.set_preview(1));
        assert_eq!((xml.program(), xml.preview()), (Some(2), Some(1)));
        assert!(xml.set_buses(1, 2));
        assert_eq!((xml.program(), xml.preview()), (Some(1), Some(2)));
        assert_eq!(xml.flag("fadeToBlack"), Some(false));
        assert_eq!(xml.flag("streaming"), None);
        assert_eq!(served("<vmix></vmix>").program(), None);
        assert!(xml.has_buses() && !served("<vmix><active></active></vmix>").has_buses());
    }

    #[test]
    fn overlays_round_trip_between_empty_and_occupied() {
        let mut xml = served(XML);
        assert_eq!(xml.overlay(1), None);
        assert_eq!(xml.overlay(2), Some(1));
        assert!(xml.has_overlay(2) && !xml.has_overlay(3));
        assert!(xml.put_overlay(1, Some(2)));
        assert!(xml.put_overlay(2, None));
        assert!(
            xml.text()
                .contains("<overlay number=\"1\">2</overlay><overlay number=\"2\" />")
        );
        // Clearing an empty channel leaves it as it is.
        assert!(xml.put_overlay(2, None));
        assert!(
            xml.text()
                .contains("<overlay number=\"1\">2</overlay><overlay number=\"2\" />")
        );
    }

    #[test]
    fn an_overlay_channel_keeps_its_other_attributes() {
        let mut xml = served(
            "<vmix><inputs><input key=\"b\" number=\"2\" title=\"B\" />\
            <input key=\"c\" number=\"3\" title=\"C\" /></inputs>\
            <overlays><overlay number=\"1\" preview=\"True\">3</overlay>\
            </overlays></vmix>",
        );
        assert_eq!(xml.overlay(1), Some(3));
        assert!(xml.put_overlay(1, None));
        assert!(
            xml.text()
                .contains("<overlay number=\"1\" preview=\"True\" />")
        );
        assert!(xml.put_overlay(1, Some(2)));
        assert!(
            xml.text()
                .contains("<overlay number=\"1\" preview=\"True\">2</overlay>")
        );
    }

    /// What `value` names in the document `xml`.
    fn named(xml: &str, value: &str) -> Option<Named> {
        served(xml).named(value)
    }

    /// The number of the input `value` names in `xml` by number, key or
    /// title.
    fn resolve(xml: &str, value: &str) -> Option<u32> {
        named(xml, value).map(|named| match named {
            Named::Input(input) => input,
            bus => panic!("{value:?} names {bus:?}"),
        })
    }

    #[test]
    fn an_input_value_reads_as_a_number_as_the_captures_show() {
        // `output-parameters-20261208`: each of these named input 1.
        for value in [
            "1", "+1", "01", " 1", "1 ", "\t1", "1\t", "\n1", "\u{b}1", "\u{c}1", "\r1",
        ] {
            assert_eq!(int32(value), Some(1), "{value:?}");
        }
        // `output2-input-zero`, `-minus-zero`, `-plus-zero`, `-double-zero`,
        // `-minus-one`, `-minus-zero-one`, `-minus-one-in-spaces` and
        // `-negative`.
        for (value, number) in [
            ("0", 0),
            ("-0", 0),
            ("+0", 0),
            ("00", 0),
            ("-1", -1),
            ("-01", -1),
            (" -1 ", -1),
            ("-3", -3),
        ] {
            assert_eq!(int32(value), Some(number), "{value:?}");
        }
        // The range of an `i32`: `title-past-largest-number` in
        // `added-inputs-20261208` for the first number past it.
        assert_eq!(int32("2147483647"), Some(i32::MAX));
        assert_eq!(int32("-2147483648"), Some(i32::MIN));
        assert_eq!(int32("2147483648"), None);
        assert_eq!(int32("-2147483649"), None);
        // No number: `output2-input-empty`, `-blank`,
        // `-leading-no-break-space`, `-fraction`, `-half`, `-next-half`,
        // `-exponent`, `-hexadecimal`, `-basic-hexadecimal`, `-parenthesised`,
        // `-full-width` and `-trailing-letter`.
        for value in [
            "", " ", "\u{a0}1", "1.0", "1.5", "2.5", "1e0", "0x1", "&H1", "(1)", "\u{ff11}", "1x",
        ] {
            assert_eq!(int32(value), None, "{value:?}");
        }
        // A sign alone or apart from its digits, and digits apart.
        for value in ["+", "-", "+ 1", "1 2", "--1"] {
            assert_eq!(int32(value), None, "{value:?}");
        }
    }

    #[test]
    fn a_guid_reads_in_each_captured_spelling() {
        const DIGITS: &str = "4d08c3c4dfd449db9cf06712760c87f8";
        // The `output2-input-key…` scenarios of `output-parameters-20261208`.
        for value in [
            "4d08c3c4-dfd4-49db-9cf0-6712760c87f8",
            "4D08C3C4-DFD4-49DB-9CF0-6712760C87F8",
            " 4d08c3c4-dfd4-49db-9cf0-6712760c87f8",
            "4d08c3c4-dfd4-49db-9cf0-6712760c87f8 ",
            "\t4d08c3c4-dfd4-49db-9cf0-6712760c87f8",
            "\u{a0}4d08c3c4-dfd4-49db-9cf0-6712760c87f8",
            "{4d08c3c4-dfd4-49db-9cf0-6712760c87f8}",
            "(4d08c3c4-dfd4-49db-9cf0-6712760c87f8)",
            "4d08c3c4dfd449db9cf06712760c87f8",
            "{0x4d08c3c4,0xdfd4,0x49db,{0x9c,0xf0,0x67,0x12,0x76,0x0c,0x87,0xf8}}",
        ] {
            assert_eq!(guid(value).as_deref(), Some(DIGITS), "{value:?}");
        }
        // Not a GUID: a digit short or long, a hyphen out of place, brackets
        // that do not match, a field without its `0x`, a title.
        for value in [
            "",
            "4d08c3c4-dfd4-49db-9cf0-6712760c87f",
            "4d08c3c4-dfd4-49db-9cf0-6712760c87f8a",
            "4d08c3c4d-fd4-49db-9cf0-6712760c87f8",
            "{4d08c3c4-dfd4-49db-9cf0-6712760c87f8)",
            "{4d08c3c4dfd449db9cf06712760c87f8}",
            "{4d08c3c4,0xdfd4,0x49db,{0x9c,0xf0,0x67,0x12,0x76,0x0c,0x87,0xf8}}",
            "{0x4d08c3c4,0xdfd4,0x49db,{0x9c,0xf0,0x67,0x12,0x76,0xc,0x87,0xf8}}",
            "NDI Camera1 (Chan 1)",
        ] {
            assert_eq!(guid(value), None, "{value:?}");
        }
    }

    /// Six inputs with GUID keys. Input 2's title is input 3's number,
    /// input 3's is input 1's key, and input 4, a Virtual input, has the
    /// short title that is input 1's title. Input 5's title is input 4's,
    /// and input 6's is a single space.
    const TITLED: &str = "<vmix><inputs>\
        <input key=\"4d08c3c4-dfd4-49db-9cf0-6712760c87f8\" number=\"1\" type=\"Colour\" title=\"Shared\" shortTitle=\"Shared\">Shared</input>\
        <input key=\"1a58b4f4-b0c0-4818-ac1c-b358679833bb\" number=\"2\" type=\"Colour\" title=\"3\" shortTitle=\"3\">3</input>\
        <input key=\"085f3d16-4df1-4e31-bed5-34c05dceedda\" number=\"3\" type=\"Colour\" title=\"4d08c3c4-dfd4-49db-9cf0-6712760c87f8\" shortTitle=\"4d08c3c4-dfd4-49db-9cf0-6712760c87f8\">k</input>\
        <input key=\"40ebc813-17b2-4bde-971e-95b38b4172bd\" number=\"4\" type=\"Virtual\" title=\"Virtual - Shared\" shortTitle=\"Shared\">v</input>\
        <input key=\"9df4cc9e-ac63-42e5-8fdb-4af370b9704b\" number=\"5\" type=\"Colour\" title=\"Virtual - Shared\" shortTitle=\"Virtual - Shared\">c</input>\
        <input key=\"0a1b2c3d-0000-4000-8000-00000000cafe\" number=\"6\" type=\"Colour\" title=\" \" shortTitle=\" \"> </input>\
        </inputs><preview>2</preview><active>1</active></vmix>";

    #[test]
    fn a_number_or_a_key_is_never_a_title() {
        // `title-later-number`, `title-earlier-key` and `title-later-key` in
        // `added-inputs-20261208`.
        assert_eq!(resolve(TITLED, "3"), Some(3));
        assert_eq!(resolve(TITLED, "03"), Some(3));
        assert_eq!(
            resolve(TITLED, "4d08c3c4-dfd4-49db-9cf0-6712760c87f8"),
            Some(1)
        );
        assert_eq!(
            resolve(TITLED, "{085F3D16-4DF1-4E31-BED5-34C05DCEEDDA}"),
            Some(3)
        );
        // In every spelling that reads as one: the white space of
        // `output2-input-leading-space`, `-trailing-tab` and
        // `-leading-carriage-return` in `output-parameters-20261208`, its
        // `output2-input-plus`, and the keys of
        // `output2-input-key-without-hyphens`, `-key-in-parentheses`,
        // `-key-hexadecimal-fields` and `-key-leading-no-break-space`.
        for value in [" 3", "3\t", "\r3", "+3"] {
            assert_eq!(resolve(TITLED, value), Some(3), "{value:?}");
        }
        for value in [
            "4d08c3c4dfd449db9cf06712760c87f8",
            "(4D08C3C4-DFD4-49DB-9CF0-6712760C87F8)",
            "{0x4d08c3c4,0xdfd4,0x49db,{0x9c,0xf0,0x67,0x12,0x76,0x0c,0x87,0xf8}}",
            "\u{a0}4d08c3c4-dfd4-49db-9cf0-6712760c87f8",
        ] {
            assert_eq!(resolve(TITLED, value), Some(1), "{value:?}");
        }
        // `title-zero` and `title-minus-one`: an input titled `0` or `-1`
        // is not what the number names.
        for (title, bus) in [("0", Named::Preview), ("-1", Named::Program)] {
            let retitled = TITLED.replace("title=\"3\"", &format!("title=\"{title}\""));
            assert_eq!(named(&retitled, title), Some(bus), "{title}");
        }
        // `title-unlisted-number` and `title-unlisted-key`: neither names
        // the input titled so.
        let retitled = TITLED.replace("title=\"3\"", "title=\"7\"");
        assert_eq!(named(&retitled, "7"), None);
        let key = "aaaaaaaa-0000-4000-8000-000000000000";
        let retitled = TITLED.replace("title=\"3\"", &format!("title=\"{key}\""));
        assert_eq!(named(&retitled, key), None);
        // `title-past-largest-number`: no number, so a title.
        let retitled = TITLED.replace("title=\"3\"", "title=\"2147483648\"");
        assert_eq!(resolve(&retitled, "2147483648"), Some(2));
    }

    #[test]
    fn a_text_names_the_first_input_with_that_title_or_short_title() {
        // `title-earlier-short-title`: input 4's short title is before
        // nothing but input 1's title, which is first.
        assert_eq!(resolve(TITLED, "Shared"), Some(1));
        let without = TITLED.replace(
            "title=\"Shared\" shortTitle=\"Shared\"",
            "title=\"A\" shortTitle=\"A\"",
        );
        assert_eq!(resolve(&without, "Shared"), Some(4));
        // `title-earlier-long-title`: input 4's title before input 5's
        // title and short title.
        assert_eq!(resolve(TITLED, "Virtual - Shared"), Some(4));
        // `title-blank`.
        assert_eq!(resolve(TITLED, " "), Some(6));
        // `output2-input-title-other-case`, and a title in spaces.
        for value in ["shared", " Shared", "Shared ", "  "] {
            assert_eq!(named(TITLED, value), None, "{value:?}");
        }
    }

    #[test]
    fn a_key_that_is_no_guid_is_named_in_either_case() {
        // `XML` keys its inputs `a` and `b`, as no vMix document does.
        assert_eq!(resolve(XML, "b"), Some(2));
        assert_eq!(resolve(XML, "B"), Some(2));
        let titled = XML.replace(
            "title=\"A\" shortTitle=\"A\"",
            "title=\"b\" shortTitle=\"b\"",
        );
        assert_eq!(resolve(&titled, "b"), Some(2));
    }

    #[test]
    fn zero_is_preview_and_minus_one_is_program() {
        // `XML` lists inputs 1 and 2.
        for value in ["0", " 0", "00", "-0"] {
            assert_eq!(named(XML, value), Some(Named::Preview), "{value:?}");
        }
        for value in ["-1", "-1 ", "-01"] {
            assert_eq!(named(XML, value), Some(Named::Program), "{value:?}");
        }
        for value in ["2", "+2", "02", " 2", "2 "] {
            assert_eq!(named(XML, value), Some(Named::Input(2)), "{value:?}");
        }
        // The white space of `output2-input-leading-tab`, `-trailing-tab`,
        // `-leading-line-feed`, `-leading-vertical-tab`, `-leading-form-feed`
        // and `-leading-carriage-return` in `output-parameters-20261208`. A
        // no-break space is none (`output2-input-leading-no-break-space`).
        for value in ["\t2", "2\t", "\n2", "\u{b}2", "\u{c}2", "\r2"] {
            assert_eq!(named(XML, value), Some(Named::Input(2)), "{value:?}");
        }
        assert_eq!(named(XML, "\u{a0}2"), None);
        // A number no input has, an empty value and a blank one.
        for value in ["3", "-2", "-3", "99999999999", "", " "] {
            assert_eq!(named(XML, value), None, "{value:?}");
        }
        // Either holds whatever the buses hold, and without them.
        let bare = "<vmix><inputs><input key=\"0\" number=\"1\" title=\"-1\" /></inputs></vmix>";
        assert_eq!(named(bare, "0"), Some(Named::Preview));
        assert_eq!(named(bare, "-1"), Some(Named::Program));
    }

    #[test]
    fn inputs_are_found_edited_and_renumbered_in_place() {
        let mut xml = served(XML);
        assert_eq!(resolve(xml.text(), "B"), Some(2));
        assert_eq!(resolve(xml.text(), "a"), Some(1));
        // A new Colour input replaces the first Blank input, or follows
        // the last input of a document without one.
        assert_eq!(xml.first_blank(), Some(2));
        assert_eq!(xml.next_colour_number(), Some(2));
        let coloured = xml.text().replace("type=\"Blank\"", "type=\"Colour\"");
        assert_eq!(served(&coloured).first_blank(), None);
        assert_eq!(served(&coloured).next_colour_number(), Some(3));
        assert_eq!(xml.number_after_last(), Some(3));
        // No number follows the largest one. Only a document written by
        // hand has it, and a Blank input in one is still replaced. Program
        // and the overlay channel follow input 1 to its number.
        let largest = |xml: &str| {
            xml.replace("number=\"1\"", &format!("number=\"{}\"", u32::MAX))
                .replace(">1<", &format!(">{}<", u32::MAX))
        };
        let full = served(&largest(&coloured));
        assert_eq!(full.number_after_last(), None);
        assert_eq!(full.next_colour_number(), None);
        let full = served(&largest(xml.text()));
        assert_eq!(full.number_after_last(), None);
        assert_eq!(full.next_colour_number(), Some(2));
        assert!(xml.set_attr(1, "volume", "6.25"));
        assert!(xml.retitle_input(1, &Titles::same("Renamed")));
        assert!(
            xml.text().contains(
                "title=\"Renamed\" shortTitle=\"Renamed\" volume=\"6.25\">Renamed</input>"
            )
        );
        assert!(xml.remove_input(1));
        assert_eq!(xml.inputs().len(), 1);
        assert_eq!(xml.inputs()[0].number, Some(1));
        assert_eq!(
            xmltext(&xml, "vmix/inputs/input[1]/@title").as_deref(),
            Some("B")
        );
        assert_eq!(xmltext(&xml, "vmix/active").as_deref(), Some("1"));
        let titles = Titles::same("C");
        assert!(xml.place_input(2, "c", "Colour", &titles));
        let placed = input_element("c", 2, "Colour", &titles);
        assert!(xml.text().contains(&format!("{placed}</inputs>")));
        assert!(xml.place_input(1, "d", "Colour", &Titles::same("D")));
        assert_eq!(xml.inputs().len(), 2);
        assert_eq!(resolve(xml.text(), "B"), None);
    }

    #[test]
    fn an_input_is_named_by_its_key_in_either_case_and_its_title_as_written() {
        // Input 1 of `output-sources-20261207`, and a second input whose
        // title is the first's in lower case.
        let xml = "<vmix><inputs>\
            <input key=\"4d08c3c4-dfd4-49db-9cf0-6712760c87f8\" number=\"1\" \
            title=\"NDI Camera1 (Chan 1)\" />\
            <input key=\"7C40A4D9-D8C2-4BDC-B349-B62C8B4EDCE3\" number=\"2\" \
            title=\"ndi camera1 (chan 1)\" />\
            </inputs></vmix>";
        // `output2-input-key` and `output2-input-key-other-case`.
        assert_eq!(
            resolve(xml, "4d08c3c4-dfd4-49db-9cf0-6712760c87f8"),
            Some(1)
        );
        assert_eq!(
            resolve(xml, "4D08C3C4-DFD4-49DB-9CF0-6712760C87F8"),
            Some(1)
        );
        assert_eq!(
            resolve(xml, "7c40a4d9-d8c2-4bdc-b349-b62c8b4edce3"),
            Some(2)
        );
        // `output2-input-title` and `output2-input-title-other-case`.
        assert_eq!(resolve(xml, "NDI Camera1 (Chan 1)"), Some(1));
        assert_eq!(resolve(xml, "ndi camera1 (chan 1)"), Some(2));
        assert_eq!(resolve(xml, "ndi cAMERA1 (cHAN 1)"), None);

        // Keys that differ only in case name the first input in document
        // order, and only ASCII letters match in either case.
        let alike = "<vmix><inputs><input key=\"Cam\" number=\"1\" title=\"A\" />\
            <input key=\"cam\" number=\"2\" title=\"B\" />\
            <input key=\"\u{e9}\" number=\"3\" title=\"C\" /></inputs></vmix>";
        assert_eq!(resolve(alike, "cam"), Some(1));
        assert_eq!(resolve(alike, "CAM"), Some(1));
        assert_eq!(resolve(alike, "\u{e9}"), Some(3));
        assert_eq!(resolve(alike, "\u{c9}"), None);
    }

    #[test]
    fn a_self_closing_input_gains_its_text_when_renamed() {
        let mut xml = served(XML);
        assert!(xml.retitle_input(2, &Titles::same("C & D")));
        assert!(
            xml.text().contains(
                "title=\"C &amp; D\" shortTitle=\"C &amp; D\">C &amp; D</input></inputs>"
            )
        );
    }

    #[test]
    fn a_new_input_is_written_and_retitled_as_vmix_writes_it() {
        // `added` in `added-inputs-20261208`: the element vMix listed for a
        // new Colour input, whose title and short title are one.
        let colour = "1a58b4f4-b0c0-4818-ac1c-b358679833bb";
        assert_eq!(
            input_element(colour, 23, "Colour", &Titles::same("Colour")),
            "<input key=\"1a58b4f4-b0c0-4818-ac1c-b358679833bb\" number=\"23\" type=\"Colour\" \
             title=\"Colour\" shortTitle=\"Colour\" state=\"Paused\" position=\"0\" duration=\"0\" \
             loop=\"False\">Colour</input>"
        );
        // `virtual-created`: the one it listed for a Virtual input made from
        // that input while it was named `Capture Source`. Its title is its
        // short title behind `Virtual - `.
        let key = "40ebc813-17b2-4bde-971e-95b38b4172bd";
        let titles = Titles::of_virtual("Capture Source");
        assert_eq!(titles.title, "Virtual - Capture Source");
        assert_eq!(titles.short, "Capture Source");
        let element = input_element(key, 25, "Virtual", &titles);
        assert_eq!(
            element,
            "<input key=\"40ebc813-17b2-4bde-971e-95b38b4172bd\" number=\"25\" type=\"Virtual\" \
             title=\"Virtual - Capture Source\" shortTitle=\"Capture Source\" state=\"Paused\" \
             position=\"0\" duration=\"0\" loop=\"False\">Virtual - Capture Source</input>"
        );

        // `virtual-title`: named `Capture Shared`, and then
        // `Virtual - Capture Source`, the element changed its title, its
        // short title and its text, the title behind `Virtual - ` each time.
        // The third name holds a character XML escapes.
        let listing = |element: &str| format!("<vmix><inputs>{element}</inputs></vmix>\r\n");
        let mut xml = served(&listing(&element));
        for name in ["Capture Shared", "Virtual - Capture Source", "A & B"] {
            let titles = Titles::of_virtual(name);
            assert!(xml.retitle_input(25, &titles), "{name}");
            assert_eq!(
                xml.text(),
                listing(&input_element(key, 25, "Virtual", &titles)),
                "{name}"
            );
        }
        assert!(xml.text().contains(
            "title=\"Virtual - A &amp; B\" shortTitle=\"A &amp; B\" state=\"Paused\" \
             position=\"0\" duration=\"0\" loop=\"False\">Virtual - A &amp; B</input>"
        ));

        // An input is found by its key as the document writes it.
        assert_eq!(xml.input_with_key(key), Some(25));
        assert_eq!(xml.input_with_key(&key.to_uppercase()), None);
        assert_eq!(xml.input_with_key("40ebc813"), None);
        assert_eq!(xml.input_with_key(colour), None);
        // The first of two inputs with one key, and none without a number.
        let twice = served(&listing(
            "<input key=\"k\" number=\"4\" title=\"A\" /><input key=\"k\" number=\"5\" title=\"B\" />\
             <input key=\"n\" title=\"C\" />",
        ));
        assert_eq!(twice.input_with_key("k"), Some(4));
        assert_eq!(twice.input_with_key("n"), None);
    }

    #[test]
    fn a_removal_leaves_every_output_row_as_it_is() {
        let list: String = (1..=5)
            .map(|number| {
                format!("<input key=\"k{number}\" number=\"{number}\" title=\"T{number}\" />")
            })
            .collect();
        let mut xml = served(&format!(
            "<vmix><inputs>{list}</inputs>{OUTPUTS}\
             <overlays><overlay number=\"1\">4</overlay></overlays>\
             <preview>4</preview><active>1</active></vmix>"
        ));
        // Output 2 on input 3, output 3 on input 5, output 4 on input 2, and
        // a number as the source of the first fullscreen output.
        for (kind, number, shown) in [
            ("output", 2, Shown::Input(3)),
            ("output", 3, Shown::Input(5)),
            ("output", 4, Shown::Input(2)),
            ("fullscreen", 1, Shown::Number(39)),
        ] {
            assert!(xml.put_output(kind, number, shown), "{kind} {number}");
        }
        let rows = xml.outputs().map(str::to_owned);
        assert_eq!(xml.output_inputs(), [3, 5, 2]);

        // Input 2 goes. The inputs after it move up one, and Preview and
        // the overlay channel follow theirs.
        assert!(xml.remove_input(2));
        assert_eq!(resolve(xml.text(), "T3"), Some(2));
        assert_eq!(resolve(xml.text(), "T5"), Some(4));
        assert_eq!((xml.program(), xml.preview()), (Some(1), Some(3)));
        assert_eq!(xml.overlay(1), Some(3));
        // No row follows. In `output2-renumbered` of `added-inputs-20261208`
        // output 2 showed input 24, and its row still read
        // `inputNumber="24"` once input 23 was removed. In `output2-removed`
        // it showed input 23, which was removed, and kept that number: the
        // next input's from then on.
        assert_eq!(xml.outputs(), rows.as_deref());
        assert_eq!(xml.output_inputs(), [3, 5, 2]);
        assert_eq!(xml.unlisted_reference(), None);

        // The last input goes, and the rows stay again.
        assert!(xml.remove_input(4));
        assert_eq!(xml.inputs().len(), 3);
        assert_eq!(xml.outputs(), rows.as_deref());
        assert_eq!(xml.unlisted_reference(), None);
    }

    #[test]
    fn escaping_covers_the_five_xml_specials_and_unescaping_inverts_it() {
        let text = "<a & 'b' \"c\">";
        let escaped = escape(text);
        assert_eq!(escaped, "&lt;a &amp; &apos;b&apos; &quot;c&quot;&gt;");
        assert_eq!(unescape(&escaped), text);
        assert_eq!(unescape("&#233;&#x2713;&#X41;"), "\u{e9}\u{2713}A");
        // Anything that is not an entity is kept.
        assert_eq!(unescape("a & b &bogus; &#xzz; &"), "a & b &bogus; &#xzz; &");
    }

    #[test]
    fn attributes_read_decoded_and_inputs_resolve_by_their_decoded_title() {
        let xml = served(
            "<vmix><inputs><input key=\"k\" number=\"1\" type=\"Colour\" \
            title=\"A &amp; B\" shortTitle=\"A &amp; B\">A &amp; B</input></inputs></vmix>",
        );
        let header = xml.input(1).expect("input 1");
        assert_eq!(header.title.as_deref(), Some("A & B"));
        assert_eq!(xml.input_attr(1, "Title"), None);
        assert_eq!(resolve(xml.text(), "A & B"), Some(1));
        assert_eq!(resolve(xml.text(), "A &amp; B"), None);
        // XMLTEXT reads the text as written; its caller decodes it.
        assert_eq!(
            xmltext(&xml, "vmix/inputs/input[1]/@title").as_deref(),
            Some("A &amp; B")
        );
    }

    #[test]
    fn text_fields_are_found_by_name() {
        let mut xml = served(
            "<vmix><inputs><input key=\"k\" number=\"1\" type=\"GT\" title=\"T\">\
            <text index=\"0\" name=\"Headline.Text\">Old</text></input></inputs></vmix>",
        );
        assert!(xml.has_text(1, "Headline.Text"));
        assert!(!xml.has_text(1, "Other.Text"));
        assert!(!xml.has_text(2, "Headline.Text"));
        assert!(xml.set_text(1, "Headline.Text", "A & B"));
        assert!(xml.text().contains(">A &amp; B</text>"));
    }

    #[test]
    fn a_self_closing_text_field_gains_its_text() {
        let mut xml = served(
            "<vmix><inputs><input key=\"k\" number=\"1\" type=\"GT\" title=\"T\">T\
            <text index=\"0\" name=\"Headline.Text\" /><text index=\"1\" name=\"Other\" />\
            </input></inputs></vmix>",
        );
        assert!(xml.set_text(1, "Headline.Text", "new"));
        assert!(xml.text().contains(
            "<text index=\"0\" name=\"Headline.Text\">new</text><text index=\"1\" name=\"Other\" />"
        ));
    }

    #[test]
    fn quoted_values_hide_markup_and_attribute_names() {
        // A `>`, a `/>` and text that reads `key="` inside values, in either
        // quote.
        let mut xml = served(
            "<vmix><inputs>\
            <input key=\"a\" number=\"1\" title=\"Mic volume=\" note='x muted=\"True\" />' \
            muted=\"False\" volume=\"100\" shortTitle=\"A > B\">A</input>\
            <input key=\"b\" number=\"2\" title=\"in/>out\" shortTitle=\"b\" />\
            </inputs></vmix>",
        );
        assert_eq!(xml.input_attr(1, "volume").as_deref(), Some("100"));
        assert_eq!(xml.input_attr(1, "muted").as_deref(), Some("False"));
        assert_eq!(xml.input_attr(1, "shortTitle").as_deref(), Some("A > B"));
        assert_eq!(xml.input_attr(2, "title").as_deref(), Some("in/>out"));
        assert_eq!(
            xmltext(&xml, "vmix/inputs/input[1]/@volume").as_deref(),
            Some("100")
        );
        assert!(xml.set_attr(1, "volume", "6.25"));
        assert!(xml.set_attr(1, "muted", "True"));
        assert!(xml.text().contains(
            "title=\"Mic volume=\" note='x muted=\"True\" />' muted=\"True\" volume=\"6.25\""
        ));
        assert!(xml.remove_input(2));
        assert!(
            xml.text().ends_with(">A</input></inputs></vmix>\r\n"),
            "{}",
            xml.text()
        );
    }

    #[test]
    fn attribute_names_are_matched_whole() {
        let mut xml = served(
            "<vmix><inputs><input key=\"a\" number=\"1\" subtitle=\"S\" title=\"T\" \
            shortTitle=\"T\" unmuted=\"x\" muted=\"False\" gainvolume=\"7\" volume=\"100\">T</input>\
            </inputs><audio><master headphonesVolume=\"100\" volume=\"100\" /></audio></vmix>",
        );
        assert_eq!(xml.input_attr(1, "title").as_deref(), Some("T"));
        assert_eq!(xml.input_attr(1, "volume").as_deref(), Some("100"));
        assert!(xml.retitle_input(1, &Titles::same("New")));
        assert!(xml.set_attr(1, "muted", "True"));
        assert!(xml.set_attr(1, "volume", "6.25"));
        assert!(xml.set_master_attr("volume", "1"));
        assert_eq!(
            xml.text(),
            "<vmix><inputs><input key=\"a\" number=\"1\" subtitle=\"S\" title=\"New\" \
            shortTitle=\"New\" unmuted=\"x\" muted=\"True\" gainvolume=\"7\" volume=\"6.25\">New</input>\
            </inputs><audio><master headphonesVolume=\"100\" volume=\"1\" /></audio></vmix>\r\n"
        );
    }

    #[test]
    fn comments_are_not_elements() {
        let xml = served(
            "<vmix><inputs>\
            <input key=\"a\" number=\"1\" title=\"A\" />\
            <!-- <input key=\"old\" number=\"4\" title=\"Old\" /> -->\
            <input key=\"c\" number=\"2\" title=\"C\" />\
            </inputs><!-- <preview>4</preview> --><preview>1</preview></vmix><!-- after -->\r\n",
        );
        assert_eq!(xml.inputs().len(), 2);
        assert_eq!(resolve(xml.text(), "4"), None);
        assert_eq!(resolve(xml.text(), "Old"), None);
        assert_eq!(xml.preview(), Some(1));
        assert_eq!(
            xmltext(&xml, "vmix/inputs/input[2]/@title").as_deref(),
            Some("C")
        );
    }

    #[test]
    fn nested_elements_do_not_stand_in_for_the_root_elements() {
        // Inputs 5 and 6 are listed for the other mix's buses.
        let mut xml = served(
            "<vmix><inputs><input key=\"a\" number=\"1\" title=\"A\">A\
            <overlay number=\"1\">3</overlay><text name=\"t\">x</text></input>\
            <input key=\"b\" number=\"2\" title=\"B\" /><input key=\"e\" number=\"5\" title=\"E\" />\
            <input key=\"f\" number=\"6\" title=\"F\" /></inputs>\
            <mix number=\"2\"><preview>5</preview><active>6</active></mix>\
            <overlays><overlay number=\"1\" /></overlays>\
            <preview>2</preview><active>1</active>\
            <audio><busA volume=\"100\" muted=\"True\" /><master volume=\"100\" /></audio></vmix>",
        );
        assert_eq!((xml.program(), xml.preview()), (Some(1), Some(2)));
        assert_eq!(xml.overlay(1), None);
        assert!(xml.has_overlay(1) && !xml.has_overlay(2));
        assert_eq!(xml.master_attr("muted"), None);
        assert!(xml.has_bus('A') && !xml.has_bus('B'));
        assert!(!xml.has_element("text"));
        assert!(xml.set_preview(1));
        assert!(
            xml.text()
                .contains("<mix number=\"2\"><preview>5</preview><active>6</active></mix>")
        );
        assert!(
            xml.text()
                .contains("<preview>1</preview><active>1</active>")
        );
        assert!(!xml.set_master_attr("muted", "True"));
    }

    #[test]
    fn whitespace_other_than_a_space_separates_names_and_attributes() {
        let mut xml = served(
            "<vmix><inputs>\r\n\
            <input\tkey=\"a\"\r\nnumber=\"1\" title=\"A\" />\n\
            <input key=\"b\"\nnumber=\"2\"\ttitle=\"B\" />\n\
            <input key=\"c\" number=\"3\" title=\"C\" />\n\
            </inputs><audio><master volume=\"100\"\r\n\tmuted=\"False\" /></audio></vmix>",
        );
        assert_eq!(
            xmltext(&xml, "vmix/inputs/input[2]/@title").as_deref(),
            Some("B")
        );
        assert_eq!(xml.master_flag("muted"), Some(false));
        assert!(xml.remove_input(1));
        assert_eq!(resolve(xml.text(), "B"), Some(1));
        assert_eq!(resolve(xml.text(), "C"), Some(2));
        assert!(xml.set_master_attr("muted", "True"));
        assert_eq!(xml.master_flag("muted"), Some(true));
    }

    /// A write to a document, reporting whether it applied.
    type Write = fn(&mut Served) -> bool;

    #[test]
    fn writes_report_a_missing_target_and_change_nothing() {
        let xml = "<vmix><inputs /><overlays><overlay number=\"1\" /></overlays>\
            <audio><master volume=\"100\" /></audio></vmix>";
        let titled = "<vmix><inputs><input key=\"a\" number=\"1\" title=\"A\" />\
            <input key=\"b\" title=\"B\" /></inputs></vmix>";
        let outputs = "<vmix><outputs>\
            <output type=\"output\" number=\"1\" source=\"Output\" ndi=\"True\" />\
            <output type=\"fullscreen\" number=\"2\" source=\"Output\" /></outputs></vmix>";
        let program_alone = "<vmix><inputs><input key=\"a\" number=\"1\" title=\"A\" />\
            <input key=\"b\" number=\"2\" title=\"B\" /></inputs><active>1</active></vmix>";
        let writes: [(&str, Write); 18] = [
            (xml, |xml| xml.put_element("streaming", "False")),
            (xml, |xml| xml.set_program(1)),
            (xml, |xml| xml.set_preview(1)),
            (program_alone, |xml| xml.set_buses(1, 2)),
            ("<vmix><version /></vmix>", |xml| xml.put_preset("p")),
            (xml, |xml| {
                xml.place_input(1, "k", "Colour", &Titles::same("C"))
            }),
            (xml, |xml| xml.remove_input(1)),
            (titled, |xml| xml.remove_input(1)),
            (titled, |xml| xml.set_attr(1, "volume", "1")),
            (titled, |xml| xml.set_attr(2, "title", "C")),
            (titled, |xml| xml.retitle_input(1, &Titles::same("C"))),
            (titled, |xml| xml.set_text(1, "Headline.Text", "x")),
            (xml, |xml| xml.set_master_attr("muted", "True")),
            ("<vmix></vmix>", |xml| xml.set_master_attr("volume", "1")),
            (xml, |xml| xml.put_overlay(2, Some(1))),
            (xml, |xml| xml.put_output("output", 2, Shown::Preview)),
            // The row is of the other type, or unlike the captured ones.
            (outputs, |xml| xml.put_output("output", 2, Shown::Preview)),
            (outputs, |xml| xml.put_output("output", 1, Shown::Preview)),
        ];
        for (index, (document, write)) in writes.into_iter().enumerate() {
            let mut edited = served(document);
            let before = edited.text().to_owned();
            assert!(!write(&mut edited), "write {index}");
            assert_eq!(edited.text(), before, "write {index}");
        }
    }

    /// One input, then the `<outputs>` of every captured document.
    fn with_outputs() -> String {
        format!(
            "<vmix><inputs><input key=\"a\" number=\"1\" title=\"A\" /></inputs>{OUTPUTS}\
             </vmix>\r\n"
        )
    }

    #[test]
    fn an_output_row_is_written_as_vmix_writes_it() {
        // The rows `output2-sequence` of `output-sources-20261207` shows, in
        // its order, and the mixes of `output2-mix-0` and `output2-mix-2`.
        let baseline = "<output type=\"output\" number=\"2\" source=\"Output\" />";
        // Inputs 1, 7 and 21, which rows below name. A row takes any other
        // number as well.
        let document = with_outputs().replace(
            "</inputs>",
            "<input key=\"g\" number=\"7\" title=\"G\" />\
             <input key=\"u\" number=\"21\" title=\"U\" /></inputs>",
        );
        let mut xml = served(&document);
        for (shown, source) in [
            (Shown::Preview, "source=\"Preview\""),
            (Shown::Input(1), "source=\"Input\" inputNumber=\"1\""),
            (Shown::MultiView, "source=\"MultiView\""),
            (Shown::Mix(1), "source=\"Mix\" mix=\"1\""),
            (Shown::Replay, "source=\"Replay\""),
            (Shown::Input(1), "source=\"Input\" inputNumber=\"1\""),
            (Shown::Mix(0), "source=\"Mix\" mix=\"0\""),
            (Shown::Mix(2), "source=\"Mix\" mix=\"2\""),
            (Shown::Input(21), "source=\"Input\" inputNumber=\"21\""),
            // `output-parameters-20261208`: the rows `Mix=59`, `Mix=256` and
            // `Mix=1000` left in a document of 22 inputs
            // (`output2-mix-sweep`), and the ones `Mix=-1` and `Mix=-8` left
            // (`output2-mix-negative-sweep`).
            (Shown::Mix(59), "source=\"Mix\" mix=\"59\""),
            (Shown::Input(197), "source=\"Input\" inputNumber=\"197\""),
            (Shown::Input(941), "source=\"Input\" inputNumber=\"941\""),
            (Shown::Number(39), "source=\"39\""),
            (Shown::Number(32), "source=\"32\""),
            (Shown::Input(1), "source=\"Input\" inputNumber=\"1\""),
            (Shown::Output, "source=\"Output\""),
        ] {
            assert!(xml.put_output("output", 2, shown), "{shown:?}");
            let row = format!("<output type=\"output\" number=\"2\" {source} />");
            assert_eq!(xml.text(), document.replace(baseline, &row), "{shown:?}");
            assert_eq!(xml.output("output", 2), OutputRow::Shows(shown));
        }
        assert_eq!(xml.text(), document);

        // A row is found by its type and its number together.
        assert!(xml.put_output("fullscreen", 2, Shown::Input(1)));
        assert!(xml.put_output("output", 4, Shown::Mix(1)));
        assert!(xml.put_output("output", 3, Shown::Input(7)));
        assert!(xml.text().contains(
            "<output type=\"fullscreen\" number=\"1\" source=\"Output\" />\
             <output type=\"fullscreen\" number=\"2\" source=\"Input\" inputNumber=\"1\" />\
             <output type=\"output\" number=\"1\" source=\"Output\" ndi=\"True\" />\
             <output type=\"output\" number=\"2\" source=\"Output\" />\
             <output type=\"output\" number=\"3\" source=\"Input\" inputNumber=\"7\" />\
             <output type=\"output\" number=\"4\" source=\"Mix\" mix=\"1\" />"
        ));
        assert_eq!(xml.output_inputs(), [1, 7]);
        assert!(served(&document).output_inputs().is_empty());
        // A row names its number whether or not an input has it, and a
        // number where the source's name goes names no input.
        assert!(xml.put_output("output", 3, Shown::Input(197)));
        assert!(xml.put_output("fullscreen", 2, Shown::Number(39)));
        assert_eq!(xml.output_inputs(), [197]);
    }

    #[test]
    fn an_output_row_may_name_an_input_the_document_does_not_list() {
        // The document lists input 1 alone.
        let document = with_outputs();
        assert_eq!(served(&document).unlisted_reference(), None);
        let row = |attributes: &str| {
            let baseline = "<output type=\"output\" number=\"2\" source=\"Output\" />";
            let changed = document.replace(baseline, &format!("<output {attributes} />"));
            assert_ne!(changed, document, "{attributes}");
            changed
        };
        // vMix served each kind of row. In `output-parameters-20261208`, a
        // document of 22 inputs, `Mix=82` and `Mix=1000` left
        // `inputNumber="23"` and `inputNumber="941"` (`output2-mix-sweep`)
        // and `Mix=-1` left `source="39"` (`output2-mix-negative-sweep`). In
        // `added-inputs-20261208` a row kept the number of the last input
        // when that input was removed (`output2-removed`).
        for attributes in [
            "type=\"output\" number=\"2\" source=\"Input\" inputNumber=\"23\"",
            "type=\"output\" number=\"2\" source=\"Input\" inputNumber=\"941\"",
            "type=\"output\" number=\"2\" source=\"39\"",
            "type=\"fullscreen\" number=\"1\" source=\"Input\" inputNumber=\"99\"",
            // A number no input has, which no bus may hold.
            "type=\"output\" number=\"2\" source=\"Input\" inputNumber=\"0\"",
            // Whatever the row's source and its other attributes.
            "type=\"output\" number=\"2\" source=\"Preview\" inputNumber=\"2\" ndi=\"True\"",
            // A row without its type or its number.
            "number=\"2\" source=\"Input\" inputNumber=\"99\"",
            "type=\"output\" source=\"Input\" inputNumber=\"99\"",
            // A listed input, no input at all, and a mix.
            "type=\"output\" number=\"2\" source=\"Input\" inputNumber=\"1\"",
            "type=\"output\" number=\"2\" source=\"Input\"",
            "type=\"output\" number=\"2\" source=\"Input\" inputNumber=\"\"",
            "type=\"output\" number=\"2\" source=\"Input\" inputNumber=\"x\"",
            "type=\"output\" number=\"2\" source=\"Input\" inputNumber=\"-1\"",
            "type=\"output\" number=\"2\" source=\"Mix\" mix=\"99\"",
        ] {
            assert_eq!(
                served(&row(attributes)).unlisted_reference(),
                None,
                "{attributes}"
            );
        }
        // Several such rows at once, which the rows still name.
        let two = row("type=\"output\" number=\"2\" source=\"Input\" inputNumber=\"8\"").replace(
            "<output type=\"fullscreen\" number=\"2\" source=\"Output\" />",
            "<output type=\"fullscreen\" number=\"2\" source=\"Input\" inputNumber=\"9\" />",
        );
        assert_eq!(served(&two).unlisted_reference(), None);
        assert_eq!(served(&two).output_inputs(), [9, 8]);
    }

    /// [`XML`] with an output on input 9, which it does not list, and the
    /// second mix of every document of `bus-inputs-20261208` where those
    /// documents have it, after the main buses: Preview 1 and Program 2.
    fn with_a_second_mix() -> String {
        let mixed = XML
            .replace(
                "</inputs>",
                "</inputs><outputs><output type=\"output\" number=\"2\" source=\"Input\" \
                 inputNumber=\"9\" /></outputs>",
            )
            .replace(
                "</vmix>",
                "<mix number=\"2\"><preview>1</preview><active>2</active></mix></vmix>",
            );
        assert_eq!(served(&mixed).mixes(), [2]);
        mixed
    }

    /// The bus or overlay of `xml` that names an input it does not list, as
    /// [`Served::new`] refuses it for: `None` for a document it serves.
    fn unlisted(xml: &str) -> Option<String> {
        match Served::new(xml) {
            Ok(_) => None,
            Err(DocumentError::UnlistedInput(reference)) => Some(reference),
            Err(error) => panic!("{error}: {xml}"),
        }
    }

    #[test]
    fn a_bus_or_an_overlay_on_an_unlisted_input_is_named_in_order() {
        let document = with_a_second_mix();
        assert_eq!(unlisted(&document), None);
        // Program, Preview, the overlay channels, then the other mix's
        // Program and its Preview: each is named before those after it, and
        // the output never.
        let unlisted_buses = [
            (
                "<active>1</active><fadeToBlack>",
                "<active>5</active><fadeToBlack>",
                "<active> names input 5",
            ),
            (
                "<preview>2</preview><active>",
                "<preview>6</preview><active>",
                "<preview> names input 6",
            ),
            (
                "<overlay number=\"1\" />",
                "<overlay number=\"1\">7</overlay>",
                "overlay 1 names input 7",
            ),
            (
                "<active>2</active></mix>",
                "<active>8</active></mix>",
                "<active> of mix 2 names input 8",
            ),
            (
                "<preview>1</preview><active>2",
                "<preview>0</preview><active>2",
                "<preview> of mix 2 names input 0",
            ),
        ];
        let mut xml = document.clone();
        for (old, new, named) in unlisted_buses.into_iter().rev() {
            let changed = xml.replace(old, new);
            assert_ne!(changed, xml, "{named}");
            xml = changed;
            assert_eq!(unlisted(&xml).as_deref(), Some(named));
        }

        // A bus of a mix that is missing, empty or not a number names no
        // input, as a main bus does not.
        for bus in ["", "<active />", "<active></active>", "<active>x</active>"] {
            let xml = document.replace("<active>2</active></mix>", &format!("{bus}</mix>"));
            assert_ne!(xml, document, "{bus}");
            assert_eq!(unlisted(&xml), None, "{bus}");
        }
        // The mixes are read in document order, whatever their numbers.
        let earlier = document.replace(
            "<mix number=\"2\">",
            "<mix number=\"3\"><preview>4</preview><active>3</active></mix><mix number=\"2\">",
        );
        let listed = earlier.replace(">4</preview><active>3<", ">1</preview><active>2<");
        assert_eq!(served(&listed).mixes(), [3, 2]);
        assert_eq!(
            unlisted(&earlier).as_deref(),
            Some("<active> of mix 3 names input 3")
        );
        let later = earlier.replace("<active>3</active>", "<active>1</active>");
        assert_eq!(
            unlisted(&later).as_deref(),
            Some("<preview> of mix 3 names input 4")
        );
    }

    #[test]
    fn no_write_puts_an_unlisted_input_on_a_bus_or_an_overlay() {
        // Inputs 1 and 2, Program 1 and Preview 2, the six outputs, and a
        // second mix with Preview 1 and Program 2.
        let document = served(
            &XML.replace("</inputs>", &format!("</inputs>{OUTPUTS}"))
                .replace(
                    "</vmix>",
                    "<mix number=\"2\"><preview>1</preview><active>2</active></mix></vmix>",
                ),
        );
        assert_eq!(document.unlisted_reference(), None);
        let writes: [(&str, Write); 11] = [
            ("Program", |xml| xml.set_program(9)),
            ("Preview", |xml| xml.set_preview(9)),
            ("Program of both buses", |xml| xml.set_buses(9, 1)),
            ("Preview of both buses", |xml| xml.set_buses(2, 9)),
            ("input 0 on Preview", |xml| xml.set_preview(0)),
            ("input 0 on both buses", |xml| xml.set_buses(2, 0)),
            ("an overlay", |xml| xml.put_overlay(1, Some(9))),
            ("Program of another mix", |xml| {
                xml.set_mix_input(2, Bus::Program, 9)
            }),
            ("Preview of another mix", |xml| {
                xml.set_mix_input(2, Bus::Preview, 0)
            }),
            // An element written over the buses, or over the inputs they
            // name.
            ("Program as an element", |xml| {
                xml.put_element("active", "9")
            }),
            ("no inputs", |xml| xml.put_element("inputs", "")),
        ];
        for (what, write) in writes {
            let mut xml = document.clone();
            assert!(!write(&mut xml), "{what}");
            assert_eq!(xml.text(), document.text(), "{what}");
        }

        // The same writes of a listed input apply. An output's row takes any
        // number, as vMix writes it: `Mix=256` left `inputNumber="197"` and
        // `Mix=-1` left `source="39"` in a document of 22 inputs
        // (`output2-mix-sweep` and `output2-mix-negative-sweep` in
        // `output-parameters-20261208`). Each write leaves a document the
        // start check accepts.
        let mut xml = document.clone();
        let writes: [Write; 10] = [
            |xml| xml.set_program(2),
            |xml| xml.set_preview(1),
            |xml| xml.set_buses(1, 2),
            |xml| xml.put_overlay(1, Some(2)),
            |xml| xml.set_mix_input(2, Bus::Program, 1),
            |xml| xml.set_mix_input(2, Bus::Preview, 2),
            |xml| xml.put_output("output", 2, Shown::Input(2)),
            |xml| xml.put_output("output", 3, Shown::Input(197)),
            |xml| xml.put_output("output", 4, Shown::Number(39)),
            // Clearing a channel names no input.
            |xml| xml.put_overlay(2, None),
        ];
        for write in writes {
            assert!(write(&mut xml));
            assert_eq!(xml.unlisted_reference(), None);
        }
        assert_eq!(xml.output_inputs(), [2, 197]);
        assert_eq!(xml.output("output", 4), OutputRow::Shows(Shown::Number(39)));
        assert_eq!(xml.overlay(1), Some(2));
        assert_eq!(xml.overlay(2), None);
        assert_eq!(xml.mix_input(2, Bus::Program), Some(1));
        assert_eq!(xml.mix_input(2, Bus::Preview), Some(2));
    }

    #[test]
    fn the_buses_of_another_mix_are_read_and_written_apart_from_the_main_ones() {
        // The buses of every document of `bus-inputs-20261208`: Program 3
        // and Preview 2, and in the mix numbered 2 Preview 1 and Program 2.
        let document = "<vmix><inputs>\
            <input key=\"a\" number=\"1\" title=\"A\" /><input key=\"b\" number=\"2\" title=\"B\" />\
            <input key=\"c\" number=\"3\" title=\"C\" /><input key=\"d\" number=\"4\" title=\"D\" />\
            </inputs><preview>2</preview><active>3</active>\
            <mix number=\"2\"><preview>1</preview><active>2</active></mix></vmix>";
        let read = served(document);
        assert_eq!(read.mixes(), [2]);
        assert_eq!(read.mix_input(2, Bus::Preview), Some(1));
        assert_eq!(read.mix_input(2, Bus::Program), Some(2));
        for bus in [Bus::Program, Bus::Preview] {
            assert!(read.has_mix_bus(2, bus));
            // The main mix is no `<mix>`, and the document lists no other.
            for mix in [0, 1, 3] {
                assert!(!read.has_mix_bus(mix, bus), "mix {mix}");
                assert_eq!(read.mix_input(mix, bus), None, "mix {mix}");
            }
        }

        // `preview-input-mix` and `active-input-mix` put input 4 on each bus
        // of that mix, and the main buses stayed.
        let mut xml = served(document);
        assert!(xml.set_mix_input(2, Bus::Preview, 4));
        assert_eq!(
            xml.text(),
            served(&document.replace("<preview>1</preview>", "<preview>4</preview>")).text()
        );
        assert!(xml.set_mix_input(2, Bus::Program, 4));
        assert!(xml.text().ends_with(
            "<preview>2</preview><active>3</active>\
             <mix number=\"2\"><preview>4</preview><active>4</active></mix></vmix>\r\n"
        ));
        // A write to the main buses leaves the mix as it is.
        assert!(xml.set_buses(1, 4));
        assert_eq!((xml.program(), xml.preview()), (Some(1), Some(4)));
        assert_eq!(xml.mix_input(2, Bus::Preview), Some(4));
        assert_eq!(xml.mix_input(2, Bus::Program), Some(4));
        // Every bus of another mix that names an input, Program first.
        assert_eq!(
            read.mix_inputs(),
            [(2, Bus::Program, 2), (2, Bus::Preview, 1)]
        );
        assert_eq!(served(XML).mix_inputs(), []);
        // A mix or an input the document does not list changes nothing.
        let before = xml.text().to_owned();
        assert!(!xml.set_mix_input(3, Bus::Preview, 1));
        assert!(!xml.set_mix_input(2, Bus::Preview, 5));
        assert_eq!(xml.text(), before);

        // Mixes in document order, each with the buses it lists. A `<mix>`
        // without a number, or one that is not the root's, is none.
        let odd = served(
            "<vmix><inputs><input key=\"a\" number=\"1\" title=\"A\">A\
            <mix number=\"9\"><active>1</active></mix></input></inputs>\
            <mix number=\"3\"><active /></mix><mix number=\"2\"><preview></preview></mix>\
            <mix><active>1</active></mix></vmix>",
        );
        assert_eq!(odd.mixes(), [3, 2]);
        assert!(odd.has_mix_bus(3, Bus::Program) && !odd.has_mix_bus(3, Bus::Preview));
        assert!(odd.has_mix_bus(2, Bus::Preview) && !odd.has_mix_bus(2, Bus::Program));
        assert!(!odd.has_mix_bus(9, Bus::Program));
        // An empty bus holds no input, and gains one as any element does.
        assert_eq!(odd.mix_input(3, Bus::Program), None);
        assert_eq!(odd.mix_input(2, Bus::Preview), None);
        let mut xml = odd.clone();
        assert!(xml.set_mix_input(3, Bus::Program, 1));
        assert!(xml.set_mix_input(2, Bus::Preview, 1));
        assert!(!xml.set_mix_input(2, Bus::Program, 1));
        assert!(xml.text().contains(
            "<mix number=\"3\"><active>1</active></mix>\
             <mix number=\"2\"><preview>1</preview></mix><mix><active>1</active></mix>"
        ));
    }

    #[test]
    fn an_output_row_keeps_its_own_quotes_and_spacing() {
        let mut xml = served(
            "<vmix><outputs><output type='output'  number='2'\n\
            source='Input' inputNumber='1'/></outputs></vmix>",
        );
        assert_eq!(xml.output("output", 2), OutputRow::Shows(Shown::Input(1)));
        assert!(xml.put_output("output", 2, Shown::Preview));
        assert_eq!(
            xml.text(),
            "<vmix><outputs><output type='output'  number='2'\nsource='Preview'/></outputs></vmix>\r\n"
        );
        assert!(xml.put_output("output", 2, Shown::Mix(2)));
        assert_eq!(
            xml.text(),
            "<vmix><outputs><output type='output'  number='2'\nsource='Mix' mix=\"2\"/></outputs>\
             </vmix>\r\n"
        );
    }

    #[test]
    fn only_a_row_in_the_captured_shape_shows_a_source() {
        let document = served(&with_outputs());
        assert_eq!(
            document.output("output", 2),
            OutputRow::Shows(Shown::Output)
        );
        assert_eq!(
            document.output("fullscreen", 1),
            OutputRow::Shows(Shown::Output)
        );
        // No such row: another number or type, a document without
        // `<outputs>`, and rows that are not the root's.
        let without = served("<vmix></vmix>");
        let nested = served(
            "<vmix><mix><outputs><output type=\"output\" number=\"2\" source=\"Output\" />\
             </outputs></mix></vmix>",
        );
        for (xml, kind, number) in [
            (&document, "output", 5),
            (&document, "fullscreen", 3),
            (&document, "Output", 2),
            (&without, "output", 2),
            (&nested, "output", 2),
        ] {
            assert_eq!(
                xml.output(kind, number),
                OutputRow::Missing,
                "{}",
                xml.text()
            );
        }
        // The first output's row carries `ndi` in every captured document.
        assert_eq!(document.output("output", 1), OutputRow::Unlike);
        for attributes in [
            "type=\"output\" number=\"2\"",
            "type=\"output\" number=\"2\" source=\"Other\"",
            "type=\"output\" number=\"2\" source=\"output\"",
            "type=\"output\" number=\"2\" source=\"Input\"",
            "type=\"output\" number=\"2\" source=\"Mix\"",
            "type=\"output\" number=\"2\" source=\"Preview\" inputNumber=\"1\"",
            "type=\"output\" number=\"2\" source=\"Input\" mix=\"1\"",
            "type=\"output\" number=\"2\" source=\"Mix\" inputNumber=\"1\"",
            "type=\"output\" number=\"2\" source=\"Input\" inputNumber=\"one\"",
            "type=\"output\" number=\"2\" source=\"Input\" inputNumber=\"1\" mix=\"1\"",
            // A number is a source as `output2-mix-negative-sweep` of
            // `output-parameters-20261208` left it, alone and as written.
            "type=\"output\" number=\"2\" source=\"39\" inputNumber=\"1\"",
            "type=\"output\" number=\"2\" source=\"39\" mix=\"1\"",
            "type=\"output\" number=\"2\" source=\"039\"",
            "type=\"output\" number=\"2\" source=\"+39\"",
            "type=\"output\" number=\"2\" source=\"-1\"",
            "type=\"output\" number=\"2\" source=\"\"",
            "type=\"output\" number=\"2\" source=\"Output\" ndi=\"True\"",
            "number=\"2\" type=\"output\" source=\"Output\"",
            "type=\"output\" source=\"Output\" number=\"2\"",
        ] {
            let document = served(&format!(
                "<vmix><outputs><output {attributes} /></outputs></vmix>"
            ));
            assert_eq!(
                document.output("output", 2),
                OutputRow::Unlike,
                "{attributes}"
            );
            let mut edited = document.clone();
            assert!(
                !edited.put_output("output", 2, Shown::Preview),
                "{attributes}"
            );
            assert_eq!(edited.text(), document.text(), "{attributes}");
        }
    }

    #[test]
    fn the_scanner_walks_well_formed_markup_and_refuses_the_rest() {
        for accepted in [
            "<vmix />",
            "<vmix></vmix>\r\n",
            " <!-- a comment --> <vmix a='1' b = \"2\"><x/><y >t</y ></vmix>\n<!-- -->",
            "<vmix><a title=\"&lt;&gt; > / />\" other='\"'>&amp; > text</a></vmix>",
            "<vmix><Ünïcode é=\"✓\">日本</Ünïcode><a-b.c:d _e=\"1\" /></vmix>",
        ] {
            assert!(scan(accepted).is_some(), "{accepted}");
        }
        for refused in [
            "",
            "text",
            "<vmix>",
            "<vmix></vmix",
            "<vmix></other>",
            "<vmix><a></vmix></a>",
            "<vmix></vmix><vmix></vmix>",
            "<vmix></vmix>trailing",
            "leading<vmix></vmix>",
            "<vmix><!-- open </vmix>",
            "<vmix a=\"1></vmix>",
            "<vmix a='1\"></vmix>",
            "<vmix a=1></vmix>",
            "<vmix a></vmix>",
            "<vmix a=\"1\"b=\"2\"></vmix>",
            "<vmix a=\"1\"",
            "<vmix><![CDATA[x]]></vmix>",
            "<?xml version=\"1.0\"?><vmix />",
            "<!DOCTYPE vmix><vmix />",
            "<vmix>< a/></vmix>",
            "<vmix><1a /></vmix>",
            "<vmix / >",
        ] {
            assert!(scan(refused).is_none(), "{refused}");
        }
    }

    /// Text with every character [`escape`] writes otherwise, and an entity
    /// as text: what a request may send as a title, a text field or a path.
    const AWKWARD: [&str; 8] = [
        "Cam \"A\" <1>",
        "it's",
        "a & b",
        "x > y < z",
        "tab\there",
        "two\r\nlines\n",
        "&amp; &#233; &bogus;",
        "\"'<>&\t\r\n",
    ];

    /// The content of `element` with its entities decoded.
    fn decoded(document: &Served, element: Option<usize>) -> Option<String> {
        element.map(|element| unescape(document.content(element)))
    }

    #[test]
    fn every_write_escapes_what_it_writes_and_reads_it_back() {
        let document = served(
            "<vmix><preset>p</preset><inputs>\
             <input key=\"a\" number=\"1\" type=\"GT\" title=\"A\" shortTitle=\"A\" state=\"Paused\">A\
             <text index=\"0\" name=\"Headline.Text\">Old</text></input>\
             <input key=\"b\" number=\"2\" type=\"Colour\" title=\"B\" shortTitle=\"B\" />\
             </inputs><streaming>False</streaming>\
             <audio><master volume=\"100\" muted=\"False\" /></audio></vmix>",
        );
        for value in AWKWARD {
            let mut xml = document.clone();
            assert!(xml.set_attr(1, "state", value), "{value:?}");
            assert_eq!(xml.input_attr(1, "state").as_deref(), Some(value));
            assert!(xml.set_master_attr("muted", value), "{value:?}");
            assert_eq!(xml.master_attr("muted").as_deref(), Some(value));
            assert!(xml.put_element("streaming", value), "{value:?}");
            let streaming = xml
                .xmltext("vmix/streaming")
                .map(|read| unescape(&read.text));
            assert_eq!(streaming.as_deref(), Some(value));
            assert!(xml.put_preset(value), "{value:?}");
            let preset = xml.xmltext("vmix/preset").map(|read| unescape(&read.text));
            assert_eq!(preset.as_deref(), Some(value));
            assert!(xml.set_text(1, "Headline.Text", value), "{value:?}");
            let field = decoded(&xml, xml.text_field(1, "Headline.Text"));
            assert_eq!(field.as_deref(), Some(value));
            // Input 2 closes in its start tag, and gains its text.
            for number in [1, 2] {
                let titles = Titles::of_virtual(value);
                assert!(xml.retitle_input(number, &titles), "{value:?}");
                let row = xml.input(number).expect("the retitled input");
                assert_eq!(row.title, Some(titles.title.clone()), "{value:?}");
                assert_eq!(row.short_title, Some(titles.short), "{value:?}");
            }
            assert!(xml.place_input(3, value, value, &Titles::same(value)));
            let row = xml.input(3).expect("the placed input");
            assert_eq!(row.key.as_deref(), Some(value));
            assert_eq!(row.kind.as_deref(), Some(value));
            assert_eq!(row.title.as_deref(), Some(value));
            assert_eq!(row.short_title.as_deref(), Some(value));
            assert_eq!(xml.input_with_key(value), Some(3));
            // Each is still a document the simulator serves as it is.
            assert_eq!(served(xml.text()).text(), xml.text(), "{value:?}");
        }
        // A preset is written where the document has none.
        let mut xml = served(document.text().replace("<preset>p</preset>", "").as_str());
        assert!(xml.put_preset(AWKWARD[0]));
        assert!(
            xml.text()
                .contains("<preset>Cam &quot;A&quot; &lt;1&gt;</preset><inputs>")
        );
    }

    #[test]
    fn a_title_with_markup_characters_is_written_escaped_in_the_baseline() {
        // The value that a write that does not escape it left in a document
        // the scanner no longer read, so that every later read found
        // nothing.
        let mut xml = served(crate::sim::BASELINE_XML);
        assert!(xml.set_attr(1, "title", "Cam \"A\" <1>"));
        assert_eq!(xml.input_attr(1, "title").as_deref(), Some("Cam \"A\" <1>"));
        assert!(xml.text().contains("title=\"Cam &quot;A&quot; &lt;1&gt;\""));
        assert_eq!((xml.program(), xml.preview()), (Some(1), Some(4)));
        assert_eq!(xml.inputs().len(), 21);
        assert!(xml.set_program(2));
    }

    #[test]
    fn an_edit_the_simulator_would_not_serve_changes_nothing() {
        let document = served(crate::sim::BASELINE_XML);
        let raw = |key: &'static str, value: &'static str| {
            move |xml: &Served| {
                let input = xml.find_input(1)?;
                Some(vec![(xml.value_range(input, key)?, value.to_owned())])
            }
        };
        // Markup written as it is, which the scanner does not read to its
        // end: an open tag in a title, a quote that ends a value early, an
        // end tag that closes the inputs.
        let unreadable: [(&str, &str); 3] = [
            ("title", "Cam \"A\" <1>"),
            ("shortTitle", "A\" B"),
            ("title", "\"></input></inputs><x a=\""),
        ];
        for (key, value) in unreadable {
            let mut xml = document.clone();
            assert!(!xml.edit(raw(key, value)), "{value}");
            assert_eq!(xml.text(), document.text(), "{value}");
            assert_eq!(xml.elements, document.elements, "{value}");
        }
        // A renumbered input, which leaves Program on no listed input.
        let mut xml = document.clone();
        assert!(!xml.edit(raw("number", "22")));
        assert_eq!(xml.text(), document.text());
        // Overlapping edits are none at all.
        let mut xml = document.clone();
        assert!(!xml.edit(|xml| {
            let input = xml.elements[xml.find_input(1)?].whole.clone();
            Some(vec![(input.clone(), String::new()), (input, String::new())])
        }));
        assert_eq!(xml.text(), document.text());
    }

    /// Every state document under the corpus directory of vMix 29.0.0.47,
    /// with its path.
    fn corpus_documents(root: &std::path::Path) -> Vec<(std::path::PathBuf, String)> {
        let mut sessions: Vec<_> = std::fs::read_dir(root)
            .expect("the corpus")
            .map(|entry| entry.expect("a corpus entry").path())
            .collect();
        sessions.sort();
        let mut documents = Vec::new();
        for session in sessions.into_iter().filter(|path| path.is_dir()) {
            let mut files: Vec<_> = std::fs::read_dir(&session)
                .expect("a capture")
                .map(|entry| entry.expect("a capture entry").path())
                .filter(|path| path.extension().is_some_and(|extension| extension == "xml"))
                .collect();
            files.sort();
            for file in files {
                let text = std::fs::read_to_string(&file).expect("a state document");
                documents.push((file, text));
            }
        }
        documents
    }

    /// Fail unless `xml`'s index is the one a fresh scan of its text finds.
    fn assert_indexed(xml: &Served, what: &str) {
        let fresh = scan(&xml.text).unwrap_or_else(|| panic!("{what}: an unreadable document"));
        assert!(
            xml.elements == fresh,
            "{what}: the index differs from a scan"
        );
    }

    #[test]
    fn every_write_to_a_captured_document_keeps_its_index_that_of_its_text() {
        let manifest_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut documents = corpus_documents(&manifest_dir.join("tests/corpus/29.0.0.47"));
        assert!(!documents.is_empty(), "the corpus has no XML snapshots");
        // A checkout also carries the corpus integration tests and full corpus.
        // The published crate carries the snapshots used by the unit tests.
        if manifest_dir.join("tests/corpus.rs").is_file() {
            assert!(documents.len() > 900, "{} documents", documents.len());
        }
        // Many captured states are the same document.
        let mut seen = std::collections::BTreeSet::new();
        documents.retain(|(_, text)| seen.insert(text.clone()));
        for (path, text) in documents {
            let path = path.display();
            let mut xml = Served::new(&text).unwrap_or_else(|error| panic!("{path}: {error}"));
            assert_indexed(&xml, &format!("{path}"));
            let check = |xml: &Served, applied: bool, what: String| {
                assert!(applied, "{path}: {what}");
                assert_indexed(xml, &format!("{path}: {what}"));
            };
            let numbers: Vec<u32> = xml
                .inputs()
                .iter()
                .filter_map(|input| input.number)
                .collect();
            // The writes to an input go to the first and the last input and
            // to each with a text field, which between them hold every place
            // such a write edits. Writing to all of the corpus's 12,000
            // inputs makes this test take tens of seconds.
            for (index, &number) in numbers.iter().enumerate() {
                let field = xml
                    .find_input(number)
                    .and_then(|input| xml.children_named(Some(input), "text").next())
                    .and_then(|field| xml.attr(field, "name"));
                if field.is_none() && index != 0 && index + 1 != numbers.len() {
                    continue;
                }
                let applied = xml.set_attr(number, "title", "A & <B>");
                check(&xml, applied, format!("the title of input {number}"));
                let applied = xml.retitle_input(number, &Titles::of_virtual("\"C\""));
                check(&xml, applied, format!("input {number} retitled"));
                if let Some(field) = field {
                    let applied = xml.set_text(number, &field, "x & y");
                    check(
                        &xml,
                        applied,
                        format!("text field {field} of input {number}"),
                    );
                }
            }
            let last = *numbers.last().expect("a listed input");
            let applied = xml.put_overlay(1, Some(last));
            check(&xml, applied, format!("input {last} on overlay 1"));
            let applied = xml.set_preview(last);
            check(&xml, applied, format!("input {last} on Preview"));
            let applied = xml.set_buses(last, numbers[0]);
            check(&xml, applied, "both buses".to_owned());
            let applied = xml.put_output("output", 2, Shown::Input(last));
            check(&xml, applied, format!("input {last} on output 2"));
            let applied = xml.put_overlay(1, None);
            check(&xml, applied, "overlay 1 cleared".to_owned());
            let applied = xml.put_element("fadeToBlack", "True");
            check(&xml, applied, "Fade to Black".to_owned());
            let applied = xml.set_master_attr("volume", "6.25");
            check(&xml, applied, "the master volume".to_owned());
            let applied = xml.put_preset("fixtures\\a & b.vmix");
            check(&xml, applied, "a preset".to_owned());
            let next = xml.number_after_last().expect("a number after the last");
            let applied = xml.place_input(next, "k", "Colour", &Titles::same("Colour"));
            check(&xml, applied, "an input placed".to_owned());
            // The input just placed is the last, and on no bus.
            let applied = xml.remove_input(next);
            check(&xml, applied, "the placed input removed".to_owned());
            let again = Served::new(&xml.text).unwrap_or_else(|error| panic!("{path}: {error}"));
            assert!(
                again.text == xml.text,
                "{path}: the document is not served as it is"
            );
        }
    }
}
