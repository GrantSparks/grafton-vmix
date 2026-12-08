//! Reading and editing the vMix XML state document in place.
//!
//! The simulator edits the captured document in place, so every byte it does
//! not change is served exactly as captured. One scanner, [`scan`], walks the
//! markup: start, end and self-closing tags, comments, and attribute values
//! in either quote. Every helper here reads and writes through it. An element
//! is found by its place under its parent, from the root `<vmix>`, and an
//! attribute by walking its start tag's `name="value"` pairs, so a write
//! lands only where a read looks. Every write reports whether it found what
//! it edits; one that did not leaves the document unchanged.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::ops::Range;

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

/// A document the scanner walked to its end.
struct Scan<'a> {
    /// The document.
    text: &'a str,
    /// Its elements in document order, the root first.
    elements: Vec<Element>,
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

/// Scan `text`: one root element, with nothing but whitespace and comments
/// around it. `None` when the scanner cannot walk it to its end: a tag,
/// comment or quote left open, an end tag that does not match the open
/// element, attributes other than `name="value"` or `name='value'` pairs
/// after whitespace, text or a second element outside the root, or markup
/// it does not read, such as a CDATA section, a processing instruction or a
/// document type declaration.
fn scan(text: &str) -> Option<Scan<'_>> {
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
    (open.is_empty() && !elements.is_empty()).then_some(Scan { text, elements })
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

/// The value of attribute `key` in `attributes`, a start tag's text after
/// its name, with its entities decoded.
pub(super) fn attr(attributes: &str, key: &str) -> Option<String> {
    raw_attr(attributes, key).map(unescape)
}

impl<'a> Scan<'a> {
    /// The name of `element`.
    fn name(&self, element: usize) -> &'a str {
        &self.text[self.elements[element].name.clone()]
    }

    /// The text of `element`'s start tag after its name.
    fn attributes(&self, element: usize) -> &'a str {
        &self.text[self.elements[element].attributes.clone()]
    }

    /// Attribute `key` of `element`, with its entities decoded.
    fn attr(&self, element: usize, key: &str) -> Option<String> {
        attr(self.attributes(element), key)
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
    fn content(&self, element: usize) -> &'a str {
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

    /// The inputs the document lists, in document order.
    fn inputs(&self) -> impl Iterator<Item = usize> + '_ {
        self.children_named(self.find(&["inputs"]), "input")
    }

    /// The first input numbered `number`.
    fn input(&self, number: u32) -> Option<usize> {
        let number = number.to_string();
        self.inputs()
            .find(|&input| self.attr(input, "number").as_deref() == Some(number.as_str()))
    }

    /// Overlay channel `channel`.
    fn overlay(&self, channel: u32) -> Option<usize> {
        let channel = channel.to_string();
        self.children_named(self.find(&["overlays"]), "overlay")
            .find(|&overlay| self.attr(overlay, "number").as_deref() == Some(channel.as_str()))
    }

    /// The `<text>` field `name` of input `number`.
    fn text_field(&self, number: u32, name: &str) -> Option<usize> {
        self.children_named(Some(self.input(number)?), "text")
            .find(|&field| self.attr(field, "name").as_deref() == Some(name))
    }
}

/// Whether the scanner walks `xml` to its end: see [`scan`].
pub(super) fn scannable(xml: &str) -> bool {
    scan(xml).is_some()
}

// Editing.

/// A change to the document: a byte range and the text that replaces it.
type Edit = (Range<usize>, String);

/// Apply the edits `plan` finds in the document `xml`, which must not
/// overlap: all of them, or none when it finds none. Report whether it
/// found them.
fn edit(xml: &mut String, plan: impl FnOnce(&Scan<'_>) -> Option<Vec<Edit>>) -> bool {
    let Some(mut edits) = scan(xml).and_then(|scan| plan(&scan)) else {
        return false;
    };
    edits.sort_by_key(|(range, _)| range.start);
    for (range, replacement) in edits.into_iter().rev() {
        xml.replace_range(range, &replacement);
    }
    true
}

/// The edit that makes `value`, already escaped, the content of `element`.
/// A self-closing element gains an end tag: `<text name="a" />` becomes
/// `<text name="a">value</text>`.
fn fill(scan: &Scan<'_>, element: usize, value: &str) -> Edit {
    match &scan.elements[element].content {
        Some(content) => (content.clone(), value.to_owned()),
        None => (
            scan.opening_end(element)..scan.elements[element].whole.end,
            format!(">{value}</{}>", scan.name(element)),
        ),
    }
}

/// The edit that empties `element`, closing it in its start tag as vMix
/// writes an empty overlay channel, `<overlay number="1" />`. An element
/// that is already self-closing is left as it is.
fn empty(scan: &Scan<'_>, element: usize) -> Edit {
    let end = scan.elements[element].whole.end;
    match scan.elements[element].content {
        Some(_) => (scan.opening_end(element)..end, " />".to_owned()),
        None => (end..end, String::new()),
    }
}

// The document's elements.

/// The text of the root's element `name`: what lies between its start and
/// end tags, child markup included, and nothing when its start tag closes
/// it.
fn element(xml: &str, name: &str) -> Option<String> {
    let scan = scan(xml)?;
    Some(scan.content(scan.find(&[name])?).to_owned())
}

/// Whether the root has an element `name`.
pub(super) fn has_element(xml: &str, name: &str) -> bool {
    scan(xml).is_some_and(|scan| scan.find(&[name]).is_some())
}

/// Make `value`, already escaped, the text of the root's element `name`,
/// preserving the rest verbatim. A document without the element is left
/// unchanged, and the result is false.
pub(super) fn put_element(xml: &mut String, name: &str, value: &str) -> bool {
    edit(xml, |scan| {
        Some(vec![fill(scan, scan.find(&[name])?, value)])
    })
}

/// `True` or `False` as a boolean; `None` for anything else.
fn parse_flag(value: Option<&str>) -> Option<bool> {
    match value {
        Some("True") => Some(true),
        Some("False") => Some(false),
        _ => None,
    }
}

/// The value of a `True`/`False` element of the root, such as
/// `fadeToBlack`: `None` when the element is missing or holds anything
/// else.
pub(super) fn flag(xml: &str, name: &str) -> Option<bool> {
    parse_flag(element(xml, name).as_deref())
}

/// `value` as the document writes a boolean: `True` or `False`.
pub(super) fn boolean(value: bool) -> &'static str {
    if value { "True" } else { "False" }
}

/// The input on Program, if the document names one.
pub(super) fn program(xml: &str) -> Option<u32> {
    bus(xml, "active")
}

/// The input on Preview, if the document names one.
pub(super) fn preview(xml: &str) -> Option<u32> {
    bus(xml, "preview")
}

/// The input number in the root's element `name`, if it holds one.
fn bus(xml: &str, name: &str) -> Option<u32> {
    element(xml, name)?.parse().ok()
}

/// The first bus or overlay of the document that names an input it does not
/// list, described for an error message: Program, Preview, the overlay
/// channels in order, then the buses of the other mixes in document order.
/// A bus or overlay that is missing, empty or not a number names none.
///
/// The rows of `<outputs>` are not held to that: vMix writes rows that name
/// no listed input, as `SetOutput2 Value=Mix&Mix=256` left
/// `source="Input" inputNumber="197"` in a document of 22 inputs
/// (`output2-mix-sweep` in `output-parameters-20261208`), and a row keeps its
/// number when its input is removed (`output2-removed` in
/// `added-inputs-20261208`).
pub(super) fn unlisted_reference(xml: &str) -> Option<String> {
    let listed = |number: u32| input(xml, number).is_some();
    if let Some(number) = program(xml).filter(|&number| !listed(number)) {
        return Some(format!("<active> names input {number}"));
    }
    if let Some(number) = preview(xml).filter(|&number| !listed(number)) {
        return Some(format!("<preview> names input {number}"));
    }
    (1..=OVERLAY_CHANNELS)
        .find_map(|channel| {
            let number = overlay(xml, channel).filter(|&number| !listed(number))?;
            Some(format!("overlay {channel} names input {number}"))
        })
        .or_else(|| {
            let (mix, bus, number) = mix_inputs(xml)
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
pub(super) fn has_buses(xml: &str) -> bool {
    scan(xml)
        .is_some_and(|scan| scan.find(&["active"]).is_some() && scan.find(&["preview"]).is_some())
}

/// The edit that puts `input` on the bus the root's element `name` holds,
/// `active` or `preview`: `None` for a document without the element, or one
/// that does not list `input`. [`set_mix_input`] and [`put_overlay`] refuse
/// an unlisted input the same way, so that none of them writes a reference
/// [`unlisted_reference`] would report.
fn on_bus(scan: &Scan<'_>, name: &str, input: u32) -> Option<Edit> {
    scan.input(input)?;
    Some(fill(scan, scan.find(&[name])?, &input.to_string()))
}

/// Put `input` on Program. A document without `<active>`, or one that does
/// not list `input`, is left unchanged, and the result is false.
pub(super) fn set_program(xml: &mut String, input: u32) -> bool {
    edit(xml, |scan| Some(vec![on_bus(scan, "active", input)?]))
}

/// Put `input` on Preview. A document without `<preview>`, or one that does
/// not list `input`, is left unchanged, and the result is false.
pub(super) fn set_preview(xml: &mut String, input: u32) -> bool {
    edit(xml, |scan| Some(vec![on_bus(scan, "preview", input)?]))
}

/// Put `program` on Program and `preview` on Preview. A document without
/// either element, or one that does not list both inputs, is left
/// unchanged, and the result is false.
pub(super) fn set_buses(xml: &mut String, program: u32, preview: u32) -> bool {
    edit(xml, |scan| {
        Some(vec![
            on_bus(scan, "active", program)?,
            on_bus(scan, "preview", preview)?,
        ])
    })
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

impl Scan<'_> {
    /// The root's `<mix>` elements, in document order: the mixes other than
    /// the main one, as
    /// `<mix number="2"><preview>1</preview><active>2</active></mix>` in
    /// the documents of `bus-inputs-20261208`.
    fn mixes(&self) -> impl Iterator<Item = usize> + '_ {
        self.children_named(self.find(&[]), "mix")
    }

    /// The element that holds `bus` of the mix numbered `mix`.
    fn mix_bus(&self, mix: u32, bus: Bus) -> Option<usize> {
        let number = mix.to_string();
        let mix = self
            .mixes()
            .find(|&mix| self.attr(mix, "number").as_deref() == Some(number.as_str()));
        self.children_named(mix, bus.element()).next()
    }
}

/// The numbers of the mixes the document lists besides the main one, in
/// document order.
pub(super) fn mixes(xml: &str) -> Vec<u32> {
    scan(xml).map_or_else(Vec::new, |scan| {
        scan.mixes()
            .filter_map(|mix| scan.attr(mix, "number")?.parse().ok())
            .collect()
    })
}

/// Whether the document lists `bus` of the mix numbered `mix`.
pub(super) fn has_mix_bus(xml: &str, mix: u32, bus: Bus) -> bool {
    scan(xml).is_some_and(|scan| scan.mix_bus(mix, bus).is_some())
}

/// The input on `bus` of the mix numbered `mix`, if the document names one.
pub(super) fn mix_input(xml: &str, mix: u32, bus: Bus) -> Option<u32> {
    let scan = scan(xml)?;
    scan.content(scan.mix_bus(mix, bus)?).parse().ok()
}

/// Every bus of the mixes besides the main one that names an input, in
/// document order, Program before Preview: the mix's number, the bus and
/// the input.
pub(super) fn mix_inputs(xml: &str) -> Vec<(u32, Bus, u32)> {
    mixes(xml)
        .into_iter()
        .flat_map(|mix| [Bus::Program, Bus::Preview].map(|bus| (mix, bus)))
        .filter_map(|(mix, bus)| Some((mix, bus, mix_input(xml, mix, bus)?)))
        .collect()
}

/// Put `input` on `bus` of the mix numbered `mix`. A document without that
/// bus, or one that does not list `input`, is left unchanged, and the
/// result is false.
pub(super) fn set_mix_input(xml: &mut String, mix: u32, bus: Bus, input: u32) -> bool {
    edit(xml, |scan| {
        scan.input(input)?;
        Some(vec![fill(
            scan,
            scan.mix_bus(mix, bus)?,
            &input.to_string(),
        )])
    })
}

/// Record `path` as the document's preset: the text of the root's
/// `<preset>`, or a new `<preset>` before `<inputs>` when there is none. A
/// document with neither is left unchanged, and the result is false.
pub(super) fn put_preset(xml: &mut String, path: &str) -> bool {
    let path = escape(path);
    edit(xml, |scan| {
        let edit = match scan.find(&["preset"]) {
            Some(preset) => fill(scan, preset, &path),
            None => {
                let at = scan.elements[scan.find(&["inputs"])?].whole.start;
                (at..at, format!("<preset>{path}</preset>"))
            }
        };
        Some(vec![edit])
    })
}

/// What an `XMLTEXT` query reads from the document.
pub(super) struct XmlText {
    /// The text, as written in the document, entities not decoded.
    pub(super) text: String,
    /// Whether the element it was read from has child elements, so that the
    /// text is that of its descendants without their markup.
    pub(super) nested: bool,
}

/// The text an `XMLTEXT` query for `path` reads: an input attribute, as
/// `vmix/inputs/input[1]/@title` names the title of the first input listed,
/// or the text of an element of the root, as `vmix/version`.
///
/// No capture reads an element that has child elements. Its text is that of
/// its descendants without their markup, comments left out: the XPath
/// string-value. That vMix answers so is an inference, not a capture. A
/// text-only element is read as written.
pub(super) fn xmltext(xml: &str, path: &str) -> Option<XmlText> {
    let scan = scan(xml)?;
    let path = path.strip_prefix("vmix/")?;
    if let Some(selector) = path.strip_prefix("inputs/input[") {
        let (position, attribute) = selector.split_once("]/@")?;
        let position = position.parse::<usize>().ok()?.checked_sub(1)?;
        let input = scan.inputs().nth(position)?;
        return raw_attr(scan.attributes(input), attribute).map(|text| XmlText {
            text: text.to_owned(),
            nested: false,
        });
    }
    let element = scan.find(&[path])?;
    let nested = scan.children(element).next().is_some();
    let text = if nested {
        scan.string_value(element)
    } else {
        scan.content(element).to_owned()
    };
    Some(XmlText { text, nested })
}

// Inputs.

/// The text of every input's start tag after its name, in document order:
/// its attributes, as [`attr`] reads them.
pub(super) fn inputs(xml: &str) -> Vec<String> {
    scan(xml).map_or_else(Vec::new, |scan| {
        scan.inputs()
            .map(|input| scan.attributes(input).to_owned())
            .collect()
    })
}

/// The text of the start tag after its name of the first input numbered
/// `number`: its attributes, as [`attr`] reads them.
pub(super) fn input(xml: &str, number: u32) -> Option<String> {
    let scan = scan(xml)?;
    Some(scan.attributes(scan.input(number)?).to_owned())
}

/// Attribute `key` of input `number`, with its entities decoded.
pub(super) fn input_attr(xml: &str, number: u32, key: &str) -> Option<String> {
    let scan = scan(xml)?;
    scan.attr(scan.input(number)?, key)
}

/// The value of boolean attribute `key` of input `number`: `None` when the
/// input or the attribute is missing or holds anything else.
pub(super) fn input_flag(xml: &str, number: u32, key: &str) -> Option<bool> {
    parse_flag(input_attr(xml, number, key).as_deref())
}

/// The number of the first input whose key is `key`, as written.
pub(super) fn input_with_key(xml: &str, key: &str) -> Option<u32> {
    inputs(xml)
        .iter()
        .find(|input| attr(input, "key").as_deref() == Some(key))
        .and_then(|input| attr(input, "number")?.parse().ok())
}

/// The highest number among the input start tags `inputs`, or 0.
pub(super) fn highest_number(inputs: &[String]) -> u32 {
    inputs
        .iter()
        .filter_map(|input| attr(input, "number")?.parse::<u32>().ok())
        .max()
        .unwrap_or(0)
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

/// What `value` names as an `Input` in the document `xml`, if anything. vMix
/// reads it as the first of these it can be.
///
/// A [number](int32). 0 is Preview and -1 is Program, as vMix's developer
/// documentation has it: "0 can be used for Preview and -1 for Active".
/// `bus-inputs-20261208` shows which input each selects, in `SetVolume`,
/// `PreviewInput`, `CutDirect`, `ActiveInput`, `AudioOn` and
/// `OverlayInput1In`: the scenarios named `…-input-zero` acted on the input
/// on Preview and those named `…-input-minus-one` on the input on Program.
/// Any other number names the input with that number, or none: a number is
/// never a key or a title. In `added-inputs-20261208` an input was titled
/// after a later input's number, an earlier one's and a number no input
/// had, and after `0` and `-1`, and each time the number named what it
/// numbers (`title-later-number`, `title-earlier-number`,
/// `title-unlisted-number`, `title-zero`, `title-minus-one`); `024` named
/// input 24 with an input titled `024` listed before it
/// (`title-later-number-behind-zero`).
///
/// A [GUID](guid), which names the input with that key, or none: it is
/// never a title either (`title-later-key`, `title-earlier-key` and
/// `title-unlisted-key`, an input titled after another's key and after a
/// key no input has). A key that is no GUID, which vMix never writes but a
/// document written for a test may, is named by itself in either ASCII
/// case.
///
/// Anything else names the first input in document order whose title or
/// short title it is, as written: `title-shared` named the first of two
/// inputs with one title, `title-blank` an input titled with a single
/// space, `title-earlier-short-title` an input by its short title though a
/// later one had that title, and `title-earlier-long-title` an input by its
/// title though a later one had that title and short title. In
/// `output-parameters-20261208` the title in the other case names none
/// (`output2-input-title-other-case`), nor does one with a space before or
/// after it (`output2-input-title-leading-space`,
/// `output2-input-title-trailing-space`), and an empty value names nothing
/// (`output2-input-empty`). The client's `State::find_input` documents the
/// same rules.
pub(super) fn named(xml: &str, value: &str) -> Option<Named> {
    if value.is_empty() {
        return None;
    }
    let list = inputs(xml);
    let listed = |input: &String| attr(input, "number")?.parse::<u32>().ok();
    let is = |input: &String, key: &str| attr(input, key).as_deref() == Some(value);
    let found = match (int32(value), guid(value)) {
        (Some(0), _) => return Some(Named::Preview),
        (Some(-1), _) => return Some(Named::Program),
        (Some(number), _) => {
            let number = u32::try_from(number).ok()?;
            list.iter().find(|input| listed(input) == Some(number))
        }
        (None, Some(digits)) => list
            .iter()
            .find(|input| attr(input, "key").and_then(|key| guid(&key)).as_ref() == Some(&digits)),
        (None, None) => list
            .iter()
            .find(|input| {
                attr(input, "key")
                    .is_some_and(|key| guid(&key).is_none() && key.eq_ignore_ascii_case(value))
            })
            .or_else(|| {
                list.iter()
                    .find(|input| is(input, "title") || is(input, "shortTitle"))
            }),
    };
    found.and_then(listed).map(Named::Input)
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

/// An input element as vMix adds it: of type `kind`, with `titles`, and
/// paused.
pub(super) fn input_element(key: &str, number: u32, kind: &str, titles: &Titles) -> String {
    let kind = escape(kind);
    let title = escape(&titles.title);
    let short = escape(&titles.short);
    format!(
        "<input key=\"{key}\" number=\"{number}\" type=\"{kind}\" title=\"{title}\" \
         shortTitle=\"{short}\" state=\"Paused\" position=\"0\" duration=\"0\" \
         loop=\"False\">{title}</input>"
    )
}

/// The number of the first Blank input, which a new Colour input replaces.
pub(super) fn first_blank(xml: &str) -> Option<u32> {
    inputs(xml)
        .iter()
        .find(|input| attr(input, "type").as_deref() == Some("Blank"))
        .and_then(|input| attr(input, "number"))
        .and_then(|number| number.parse().ok())
}

/// The number after the highest among the inputs, which a new input takes
/// when it replaces none: `None` where the highest is the largest a number
/// can be, as only a document written by hand has it.
pub(super) fn number_after_last(xml: &str) -> Option<u32> {
    highest_number(&inputs(xml)).checked_add(1)
}

/// The number a new Colour input takes: that of the [first Blank
/// input](first_blank), which it replaces, or [the number after the
/// last](number_after_last).
pub(super) fn next_colour_number(xml: &str) -> Option<u32> {
    first_blank(xml).or_else(|| number_after_last(xml))
}

/// Put the input element `element` in place of the input numbered
/// `number`, or after the last input when none has that number. A document
/// without an `<inputs>` element that can hold it, one with an end tag, is
/// left unchanged, and the result is false.
pub(super) fn place_input(xml: &mut String, number: u32, element: &str) -> bool {
    edit(xml, |scan| {
        let range = match scan.input(number) {
            Some(input) => scan.elements[input].whole.clone(),
            None => {
                let end = match scan.inputs().last() {
                    Some(last) => scan.elements[last].whole.end,
                    None => scan.elements[scan.find(&["inputs"])?].content.as_ref()?.end,
                };
                end..end
            }
        };
        Some(vec![(range, element.to_owned())])
    })
}

impl Scan<'_> {
    /// The numbers the inputs left by removing `removed` take, by their
    /// number now: they are numbered 1, 2, 3 and so on in document order.
    /// `None` when one of them has no number.
    fn renumbering(&self, removed: usize) -> Option<BTreeMap<u32, u32>> {
        let mut numbers = BTreeMap::new();
        let kept = self.inputs().filter(|&input| input != removed);
        for (index, input) in kept.enumerate() {
            let old = self.attr(input, "number")?.parse().ok()?;
            numbers.entry(old).or_insert(u32::try_from(index + 1).ok()?);
        }
        Some(numbers)
    }
}

/// The numbers the inputs left by removing input `number` take, by their
/// number now: they are numbered 1, 2, 3 and so on in document order. `None`
/// for a document without the input, or with another input without a number.
pub(super) fn renumbering(xml: &str, number: u32) -> Option<BTreeMap<u32, u32>> {
    let scan = scan(xml)?;
    scan.renumbering(scan.input(number)?)
}

/// Remove input `number`, number the inputs left 1, 2, 3 and so on in
/// document order, and move Program, Preview and every overlay channel that
/// name a renumbered input to its new number: one edit, so that the inputs
/// and the buses cannot disagree. A bus that names the removed input, or no
/// listed input, is left as it is, and so is every row of `<outputs>`: a
/// row kept its `inputNumber` when the input before its own was removed and
/// when its own was (`output2-renumbered` and `output2-removed` in
/// `added-inputs-20261208`), and so named another input afterwards. A
/// document without the input, or with another input without a number, is
/// left unchanged, and the result is false.
pub(super) fn remove_input(xml: &mut String, number: u32) -> bool {
    edit(xml, |scan| {
        let removed = scan.input(number)?;
        let numbers = scan.renumbering(removed)?;
        let mut edits = vec![(scan.elements[removed].whole.clone(), String::new())];
        let kept = scan.inputs().filter(|&input| input != removed);
        for (index, input) in kept.enumerate() {
            edits.push((scan.value_range(input, "number")?, (index + 1).to_string()));
        }
        let overlays = scan.children_named(scan.find(&["overlays"]), "overlay");
        let buses = ["active", "preview"]
            .into_iter()
            .filter_map(|name| scan.find(&[name]))
            .chain(overlays);
        for bus in buses {
            let content = scan.elements[bus].content.clone();
            let new = content
                .as_ref()
                .and_then(|content| scan.text[content.clone()].parse::<u32>().ok())
                .and_then(|old| numbers.get(&old));
            if let (Some(content), Some(new)) = (content, new) {
                edits.push((content, new.to_string()));
            }
        }
        Some(edits)
    })
}

/// Set attribute `key` of input `number` to `value`, which must already be
/// escaped. A document without the input, or an input without the
/// attribute, is left unchanged, and the result is false.
pub(super) fn set_attr(xml: &mut String, number: u32, key: &str, value: &str) -> bool {
    edit(xml, |scan| {
        let range = scan.value_range(scan.input(number)?, key)?;
        Some(vec![(range, value.to_owned())])
    })
}

/// Give input `number` `titles`, as vMix does: its title, its short title,
/// and its text up to any child element, which is its title
/// (`catalog-20261123`, and `virtual-title` in `added-inputs-20261208` for a
/// Virtual input, whose two titles differ). A self-closing input gains the
/// text and an end tag. A document without the input, or an input without a
/// title or a short title, is left unchanged, and the result is false.
pub(super) fn retitle_input(xml: &mut String, number: u32, titles: &Titles) -> bool {
    let title = escape(&titles.title);
    let short = escape(&titles.short);
    edit(xml, |scan| {
        let input = scan.input(number)?;
        let text = match &scan.elements[input].content {
            Some(content) => {
                let leading = scan.content(input);
                let end = content.start + leading.find('<').unwrap_or(leading.len());
                (content.start..end, title.clone())
            }
            None => fill(scan, input, &title),
        };
        Some(vec![
            (scan.value_range(input, "title")?, title.clone()),
            (scan.value_range(input, "shortTitle")?, short),
            text,
        ])
    })
}

/// Whether input `number` has a `<text>` field `name`.
pub(super) fn has_text(xml: &str, number: u32, name: &str) -> bool {
    scan(xml).is_some_and(|scan| scan.text_field(number, name).is_some())
}

/// Make `value` the text of the `<text>` field `name` of input `number`. A
/// self-closing field gains the text and an end tag. A document without the
/// field is left unchanged, and the result is false.
pub(super) fn set_text(xml: &mut String, number: u32, name: &str, value: &str) -> bool {
    let value = escape(value);
    edit(xml, |scan| {
        Some(vec![fill(scan, scan.text_field(number, name)?, &value)])
    })
}

// Audio.

/// Attribute `key` of the master audio bus, `<master>` in `<audio>`, with
/// its entities decoded.
pub(super) fn master_attr(xml: &str, key: &str) -> Option<String> {
    let scan = scan(xml)?;
    scan.attr(scan.find(&["audio", "master"])?, key)
}

/// The value of boolean attribute `key` of the master audio bus.
pub(super) fn master_flag(xml: &str, key: &str) -> Option<bool> {
    parse_flag(master_attr(xml, key).as_deref())
}

/// Set attribute `key` of the master audio bus to `value`, which must
/// already be escaped. A document without the bus, or a bus without the
/// attribute, is left unchanged, and the result is false.
pub(super) fn set_master_attr(xml: &mut String, key: &str, value: &str) -> bool {
    edit(xml, |scan| {
        let range = scan.value_range(scan.find(&["audio", "master"])?, key)?;
        Some(vec![(range, value.to_owned())])
    })
}

/// Whether the document lists audio bus `letter`, such as `A`, as `<busA>`
/// in `<audio>`.
pub(super) fn has_bus(xml: &str, letter: char) -> bool {
    let name = format!("bus{letter}");
    scan(xml).is_some_and(|scan| scan.find(&["audio", name.as_str()]).is_some())
}

// Transitions and overlays.

/// The duration in milliseconds of transition button `slot`, such as `"2"`.
pub(super) fn transition_duration(xml: &str, slot: &str) -> Option<u64> {
    let scan = scan(xml)?;
    let button = scan
        .children_named(scan.find(&["transitions"]), "transition")
        .find(|&button| scan.attr(button, "number").as_deref() == Some(slot))?;
    scan.attr(button, "duration")?.parse().ok()
}

/// Whether the document lists overlay `channel`.
pub(super) fn has_overlay(xml: &str, channel: u32) -> bool {
    scan(xml).is_some_and(|scan| scan.overlay(channel).is_some())
}

/// The input on overlay `channel`, if any.
pub(super) fn overlay(xml: &str, channel: u32) -> Option<u32> {
    let scan = scan(xml)?;
    scan.content(scan.overlay(channel)?).parse().ok()
}

/// Put `input` on overlay `channel`, or clear the channel with `None`. An
/// empty channel closes in its start tag, as vMix writes it. A document
/// without the channel, or one that does not list `input`, is left
/// unchanged, and the result is false.
pub(super) fn put_overlay(xml: &mut String, channel: u32, input: Option<u32>) -> bool {
    edit(xml, |scan| {
        let overlay = scan.overlay(channel)?;
        let edit = match input {
            Some(input) => {
                scan.input(input)?;
                fill(scan, overlay, &input.to_string())
            }
            None => empty(scan, overlay),
        };
        Some(vec![edit])
    })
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

impl Scan<'_> {
    /// The rows of `<outputs>`, in document order.
    fn outputs(&self) -> impl Iterator<Item = usize> + '_ {
        self.children_named(self.find(&["outputs"]), "output")
    }

    /// The row for output `number` of type `kind`, `fullscreen` or `output`:
    /// the first with that `type` and `number`.
    fn output(&self, kind: &str, number: u32) -> Option<usize> {
        let number = number.to_string();
        self.outputs().find(|&row| {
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

    /// The input the `<output>` row `row` names in `inputNumber`: none for a
    /// row without the attribute, or with one that is empty or not a number.
    fn output_input(&self, row: usize) -> Option<u32> {
        self.attr(row, "inputNumber")?.parse().ok()
    }
}

/// How the document records output `number` of type `kind`, `fullscreen` or
/// `output`.
pub(super) fn output(xml: &str, kind: &str, number: u32) -> OutputRow {
    scan(xml)
        .and_then(|scan| {
            let row = scan.output(kind, number)?;
            Some(scan.shown(row).map_or(OutputRow::Unlike, OutputRow::Shows))
        })
        .unwrap_or(OutputRow::Missing)
}

/// The inputs the rows of `<outputs>` name in `inputNumber`, in document
/// order.
pub(super) fn output_inputs(xml: &str) -> Vec<u32> {
    scan(xml).map_or_else(Vec::new, |scan| {
        scan.outputs()
            .filter_map(|row| scan.output_input(row))
            .collect()
    })
}

/// The rows of `<outputs>` as the document writes them: `None` for a
/// document without the element.
pub(super) fn outputs(xml: &str) -> Option<String> {
    element(xml, "outputs")
}

/// Make the row for output `number` of type `kind` show `shown`, as vMix
/// writes it: the source, then the attribute that names its input or mix,
/// and nothing of what the row showed before (`output2-sequence` in
/// `output-sources-20261207`). A document without the row, or whose row is
/// unlike the ones the captures change, is left unchanged, and the result
/// is false.
pub(super) fn put_output(xml: &mut String, kind: &str, number: u32, shown: Shown) -> bool {
    edit(xml, |scan| {
        let row = scan.output(kind, number)?;
        scan.shown(row)?;
        let source = scan.value_range(row, "source")?;
        // Whatever follows the source's closing quote is the attribute the
        // row no longer needs.
        let after = source.end + 1..scan.opening_end(row);
        let names = shown
            .names()
            .map_or_else(String::new, |(name, value)| format!(" {name}=\"{value}\""));
        Some(vec![(source, shown.source().into_owned()), (after, names)])
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The text of [`super::xmltext`] alone.
    fn xmltext(xml: &str, path: &str) -> Option<String> {
        super::xmltext(xml, path).map(|read| read.text)
    }

    const XML: &str = "<vmix><inputs>\
        <input key=\"a\" number=\"1\" type=\"Colour\" title=\"A\" shortTitle=\"A\" volume=\"100\">A</input>\
        <input key=\"b\" number=\"2\" type=\"Blank\" title=\"B\" shortTitle=\"B\" />\
        </inputs><overlays><overlay number=\"1\" /><overlay number=\"2\">1</overlay></overlays>\
        <preview>2</preview><active>1</active><fadeToBlack>False</fadeToBlack></vmix>";

    #[test]
    fn buses_and_flags_read_their_elements() {
        let mut xml = XML.to_owned();
        assert_eq!((program(&xml), preview(&xml)), (Some(1), Some(2)));
        assert!(set_program(&mut xml, 2));
        assert!(set_preview(&mut xml, 1));
        assert_eq!((program(&xml), preview(&xml)), (Some(2), Some(1)));
        assert!(set_buses(&mut xml, 1, 2));
        assert_eq!((program(&xml), preview(&xml)), (Some(1), Some(2)));
        assert_eq!(flag(&xml, "fadeToBlack"), Some(false));
        assert_eq!(flag(&xml, "streaming"), None);
        assert_eq!(program("<vmix />"), None);
        assert!(has_buses(&xml) && !has_buses("<vmix><active>1</active></vmix>"));
    }

    #[test]
    fn overlays_round_trip_between_empty_and_occupied() {
        let mut xml = XML.to_owned();
        assert_eq!(overlay(&xml, 1), None);
        assert_eq!(overlay(&xml, 2), Some(1));
        assert!(has_overlay(&xml, 2) && !has_overlay(&xml, 3));
        assert!(put_overlay(&mut xml, 1, Some(2)));
        assert!(put_overlay(&mut xml, 2, None));
        assert!(xml.contains("<overlay number=\"1\">2</overlay><overlay number=\"2\" />"));
        // Clearing an empty channel leaves it as it is.
        assert!(put_overlay(&mut xml, 2, None));
        assert!(xml.contains("<overlay number=\"1\">2</overlay><overlay number=\"2\" />"));
    }

    #[test]
    fn an_overlay_channel_keeps_its_other_attributes() {
        let mut xml = "<vmix><inputs><input key=\"b\" number=\"2\" title=\"B\" />\
            <input key=\"c\" number=\"3\" title=\"C\" /></inputs>\
            <overlays><overlay number=\"1\" preview=\"True\">3</overlay>\
            </overlays></vmix>"
            .to_owned();
        assert_eq!(overlay(&xml, 1), Some(3));
        assert!(put_overlay(&mut xml, 1, None));
        assert!(xml.contains("<overlay number=\"1\" preview=\"True\" />"));
        assert!(put_overlay(&mut xml, 1, Some(2)));
        assert!(xml.contains("<overlay number=\"1\" preview=\"True\">2</overlay>"));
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
        let mut xml = XML.to_owned();
        assert_eq!(resolve(&xml, "B"), Some(2));
        assert_eq!(resolve(&xml, "a"), Some(1));
        // A new Colour input replaces the first Blank input, or follows
        // the last input of a document without one.
        assert_eq!(first_blank(&xml), Some(2));
        assert_eq!(next_colour_number(&xml), Some(2));
        let coloured = xml.replace("type=\"Blank\"", "type=\"Colour\"");
        assert_eq!(first_blank(&coloured), None);
        assert_eq!(next_colour_number(&coloured), Some(3));
        assert_eq!(number_after_last(&xml), Some(3));
        // No number follows the largest one. Only a document written by
        // hand has it, and a Blank input in one is still replaced.
        let largest = format!("number=\"{}\"", u32::MAX);
        let full = coloured.replace("number=\"1\"", &largest);
        assert_eq!(number_after_last(&full), None);
        assert_eq!(next_colour_number(&full), None);
        let full = xml.replace("number=\"1\"", &largest);
        assert_eq!(number_after_last(&full), None);
        assert_eq!(next_colour_number(&full), Some(2));
        assert!(set_attr(&mut xml, 1, "volume", "6.25"));
        assert!(retitle_input(&mut xml, 1, &Titles::same("Renamed")));
        assert!(
            xml.contains(
                "title=\"Renamed\" shortTitle=\"Renamed\" volume=\"6.25\">Renamed</input>"
            )
        );
        assert!(remove_input(&mut xml, 1));
        assert_eq!(inputs(&xml).len(), 1);
        assert_eq!(attr(&inputs(&xml)[0], "number").as_deref(), Some("1"));
        assert_eq!(
            xmltext(&xml, "vmix/inputs/input[1]/@title").as_deref(),
            Some("B")
        );
        assert_eq!(xmltext(&xml, "vmix/active").as_deref(), Some("1"));
        assert!(place_input(&mut xml, 2, "<input number=\"2\" />"));
        assert!(xml.contains("<input number=\"2\" /></inputs>"));
        assert!(place_input(&mut xml, 1, "<input number=\"1\" />"));
        assert_eq!(inputs(&xml).len(), 2);
        assert_eq!(resolve(&xml, "B"), None);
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
        let mut xml = XML.to_owned();
        assert!(retitle_input(&mut xml, 2, &Titles::same("C & D")));
        assert!(
            xml.contains("title=\"C &amp; D\" shortTitle=\"C &amp; D\">C &amp; D</input></inputs>")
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
        let listing = |element: &str| format!("<vmix><inputs>{element}</inputs></vmix>");
        let mut xml = listing(&element);
        for name in ["Capture Shared", "Virtual - Capture Source", "A & B"] {
            let titles = Titles::of_virtual(name);
            assert!(retitle_input(&mut xml, 25, &titles), "{name}");
            assert_eq!(
                xml,
                listing(&input_element(key, 25, "Virtual", &titles)),
                "{name}"
            );
        }
        assert!(xml.contains(
            "title=\"Virtual - A &amp; B\" shortTitle=\"A &amp; B\" state=\"Paused\" \
             position=\"0\" duration=\"0\" loop=\"False\">Virtual - A &amp; B</input>"
        ));

        // An input is found by its key as the document writes it.
        assert_eq!(input_with_key(&xml, key), Some(25));
        assert_eq!(input_with_key(&xml, &key.to_uppercase()), None);
        assert_eq!(input_with_key(&xml, "40ebc813"), None);
        assert_eq!(input_with_key(&xml, colour), None);
        // The first of two inputs with one key, and none without a number.
        let twice = listing(
            "<input key=\"k\" number=\"4\" title=\"A\" /><input key=\"k\" number=\"5\" title=\"B\" />\
             <input key=\"n\" title=\"C\" />",
        );
        assert_eq!(input_with_key(&twice, "k"), Some(4));
        assert_eq!(input_with_key(&twice, "n"), None);
    }

    #[test]
    fn a_removal_leaves_every_output_row_as_it_is() {
        let list: String = (1..=5)
            .map(|number| {
                format!("<input key=\"k{number}\" number=\"{number}\" title=\"T{number}\" />")
            })
            .collect();
        let mut xml = format!(
            "<vmix><inputs>{list}</inputs>{OUTPUTS}\
             <overlays><overlay number=\"1\">4</overlay></overlays>\
             <preview>4</preview><active>1</active></vmix>"
        );
        // Output 2 on input 3, output 3 on input 5, output 4 on input 2, and
        // a number as the source of the first fullscreen output.
        for (kind, number, shown) in [
            ("output", 2, Shown::Input(3)),
            ("output", 3, Shown::Input(5)),
            ("output", 4, Shown::Input(2)),
            ("fullscreen", 1, Shown::Number(39)),
        ] {
            assert!(put_output(&mut xml, kind, number, shown), "{kind} {number}");
        }
        let rows = outputs(&xml);
        assert_eq!(output_inputs(&xml), [3, 5, 2]);

        // Input 2 goes. The inputs after it move up one, and Preview and
        // the overlay channel follow theirs.
        assert!(remove_input(&mut xml, 2));
        assert_eq!(resolve(&xml, "T3"), Some(2));
        assert_eq!(resolve(&xml, "T5"), Some(4));
        assert_eq!((program(&xml), preview(&xml)), (Some(1), Some(3)));
        assert_eq!(overlay(&xml, 1), Some(3));
        // No row follows. In `output2-renumbered` of `added-inputs-20261208`
        // output 2 showed input 24, and its row still read
        // `inputNumber="24"` once input 23 was removed. In `output2-removed`
        // it showed input 23, which was removed, and kept that number: the
        // next input's from then on.
        assert_eq!(outputs(&xml), rows);
        assert_eq!(output_inputs(&xml), [3, 5, 2]);
        assert_eq!(unlisted_reference(&xml), None);

        // The last input goes, and the rows stay again.
        assert!(remove_input(&mut xml, 4));
        assert_eq!(inputs(&xml).len(), 3);
        assert_eq!(outputs(&xml), rows);
        assert_eq!(unlisted_reference(&xml), None);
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
        let xml = "<vmix><inputs><input key=\"k\" number=\"1\" type=\"Colour\" \
            title=\"A &amp; B\" shortTitle=\"A &amp; B\">A &amp; B</input></inputs></vmix>";
        let header = input(xml, 1).expect("input 1");
        assert_eq!(attr(&header, "title").as_deref(), Some("A & B"));
        assert_eq!(attr(&header, "Title"), None);
        assert_eq!(resolve(xml, "A & B"), Some(1));
        assert_eq!(resolve(xml, "A &amp; B"), None);
        // XMLTEXT reads the text as written; its caller decodes it.
        assert_eq!(
            xmltext(xml, "vmix/inputs/input[1]/@title").as_deref(),
            Some("A &amp; B")
        );
    }

    #[test]
    fn text_fields_are_found_by_name() {
        let xml = "<vmix><inputs><input key=\"k\" number=\"1\" type=\"GT\" title=\"T\">\
            <text index=\"0\" name=\"Headline.Text\">Old</text></input></inputs></vmix>";
        assert!(has_text(xml, 1, "Headline.Text"));
        assert!(!has_text(xml, 1, "Other.Text"));
        assert!(!has_text(xml, 2, "Headline.Text"));
        let mut xml = xml.to_owned();
        assert!(set_text(&mut xml, 1, "Headline.Text", "A & B"));
        assert!(xml.contains(">A &amp; B</text>"));
    }

    #[test]
    fn a_self_closing_text_field_gains_its_text() {
        let mut xml = "<vmix><inputs><input key=\"k\" number=\"1\" type=\"GT\" title=\"T\">T\
            <text index=\"0\" name=\"Headline.Text\" /><text index=\"1\" name=\"Other\" />\
            </input></inputs></vmix>"
            .to_owned();
        assert!(set_text(&mut xml, 1, "Headline.Text", "new"));
        assert!(xml.contains(
            "<text index=\"0\" name=\"Headline.Text\">new</text><text index=\"1\" name=\"Other\" />"
        ));
    }

    #[test]
    fn quoted_values_hide_markup_and_attribute_names() {
        // A `>`, a `/>` and text that reads `key="` inside values, in either
        // quote.
        let mut xml = "<vmix><inputs>\
            <input key=\"a\" number=\"1\" title=\"Mic volume=\" note='x muted=\"True\" />' \
            muted=\"False\" volume=\"100\" shortTitle=\"A > B\">A</input>\
            <input key=\"b\" number=\"2\" title=\"in/>out\" shortTitle=\"b\" />\
            </inputs></vmix>"
            .to_owned();
        assert_eq!(input_attr(&xml, 1, "volume").as_deref(), Some("100"));
        assert_eq!(input_attr(&xml, 1, "muted").as_deref(), Some("False"));
        assert_eq!(input_attr(&xml, 1, "shortTitle").as_deref(), Some("A > B"));
        assert_eq!(input_attr(&xml, 2, "title").as_deref(), Some("in/>out"));
        assert_eq!(
            xmltext(&xml, "vmix/inputs/input[1]/@volume").as_deref(),
            Some("100")
        );
        assert!(set_attr(&mut xml, 1, "volume", "6.25"));
        assert!(set_attr(&mut xml, 1, "muted", "True"));
        assert!(xml.contains(
            "title=\"Mic volume=\" note='x muted=\"True\" />' muted=\"True\" volume=\"6.25\""
        ));
        assert!(remove_input(&mut xml, 2));
        assert!(xml.ends_with(">A</input></inputs></vmix>"), "{xml}");
    }

    #[test]
    fn attribute_names_are_matched_whole() {
        let mut xml = "<vmix><inputs><input key=\"a\" number=\"1\" subtitle=\"S\" title=\"T\" \
            shortTitle=\"T\" unmuted=\"x\" muted=\"False\" gainvolume=\"7\" volume=\"100\">T</input>\
            </inputs><audio><master headphonesVolume=\"100\" volume=\"100\" /></audio></vmix>"
            .to_owned();
        assert_eq!(input_attr(&xml, 1, "title").as_deref(), Some("T"));
        assert_eq!(input_attr(&xml, 1, "volume").as_deref(), Some("100"));
        assert!(retitle_input(&mut xml, 1, &Titles::same("New")));
        assert!(set_attr(&mut xml, 1, "muted", "True"));
        assert!(set_attr(&mut xml, 1, "volume", "6.25"));
        assert!(set_master_attr(&mut xml, "volume", "1"));
        assert_eq!(
            xml,
            "<vmix><inputs><input key=\"a\" number=\"1\" subtitle=\"S\" title=\"New\" \
            shortTitle=\"New\" unmuted=\"x\" muted=\"True\" gainvolume=\"7\" volume=\"6.25\">New</input>\
            </inputs><audio><master headphonesVolume=\"100\" volume=\"1\" /></audio></vmix>"
        );
    }

    #[test]
    fn comments_are_not_elements() {
        let xml = "<!-- before --><vmix><inputs>\
            <input key=\"a\" number=\"1\" title=\"A\" />\
            <!-- <input key=\"old\" number=\"4\" title=\"Old\" /> -->\
            <input key=\"c\" number=\"2\" title=\"C\" />\
            </inputs><!-- <preview>4</preview> --><preview>1</preview></vmix><!-- after -->\r\n";
        assert_eq!(inputs(xml).len(), 2);
        assert_eq!(resolve(xml, "4"), None);
        assert_eq!(resolve(xml, "Old"), None);
        assert_eq!(preview(xml), Some(1));
        assert_eq!(
            xmltext(xml, "vmix/inputs/input[2]/@title").as_deref(),
            Some("C")
        );
    }

    #[test]
    fn nested_elements_do_not_stand_in_for_the_root_elements() {
        let mut xml = "<vmix><inputs><input key=\"a\" number=\"1\" title=\"A\">A\
            <overlay number=\"1\">3</overlay><text name=\"t\">x</text></input></inputs>\
            <mix number=\"2\"><preview>5</preview><active>6</active></mix>\
            <overlays><overlay number=\"1\" /></overlays>\
            <preview>2</preview><active>1</active>\
            <audio><busA volume=\"100\" muted=\"True\" /><master volume=\"100\" /></audio></vmix>"
            .to_owned();
        assert_eq!((program(&xml), preview(&xml)), (Some(1), Some(2)));
        assert_eq!(overlay(&xml, 1), None);
        assert!(has_overlay(&xml, 1) && !has_overlay(&xml, 2));
        assert_eq!(master_attr(&xml, "muted"), None);
        assert!(has_bus(&xml, 'A') && !has_bus(&xml, 'B'));
        assert!(!has_element(&xml, "text"));
        assert!(set_preview(&mut xml, 1));
        assert!(xml.contains("<mix number=\"2\"><preview>5</preview><active>6</active></mix>"));
        assert!(xml.contains("<preview>1</preview><active>1</active>"));
        assert!(!set_master_attr(&mut xml, "muted", "True"));
    }

    #[test]
    fn whitespace_other_than_a_space_separates_names_and_attributes() {
        let mut xml = "<vmix><inputs>\r\n\
            <input\tkey=\"a\"\r\nnumber=\"1\" title=\"A\" />\n\
            <input key=\"b\"\nnumber=\"2\"\ttitle=\"B\" />\n\
            <input key=\"c\" number=\"3\" title=\"C\" />\n\
            </inputs><audio><master volume=\"100\"\r\n\tmuted=\"False\" /></audio></vmix>"
            .to_owned();
        assert_eq!(
            xmltext(&xml, "vmix/inputs/input[2]/@title").as_deref(),
            Some("B")
        );
        assert_eq!(master_flag(&xml, "muted"), Some(false));
        assert!(remove_input(&mut xml, 1));
        assert_eq!(resolve(&xml, "B"), Some(1));
        assert_eq!(resolve(&xml, "C"), Some(2));
        assert!(set_master_attr(&mut xml, "muted", "True"));
        assert_eq!(master_flag(&xml, "muted"), Some(true));
    }

    /// A write to a document, reporting whether it applied.
    type Write = fn(&mut String) -> bool;

    #[test]
    fn writes_report_a_missing_target_and_change_nothing() {
        let xml = "<vmix><inputs /><overlays><overlay number=\"1\" /></overlays>\
            <audio><master volume=\"100\" /></audio></vmix>";
        let titled = "<vmix><inputs><input key=\"a\" number=\"1\" title=\"A\" />\
            <input key=\"b\" title=\"B\" /></inputs></vmix>";
        let outputs = "<vmix><outputs>\
            <output type=\"output\" number=\"1\" source=\"Output\" ndi=\"True\" />\
            <output type=\"fullscreen\" number=\"2\" source=\"Output\" /></outputs></vmix>";
        let writes: [(&str, Write); 19] = [
            (xml, |xml| put_element(xml, "streaming", "False")),
            (xml, |xml| set_program(xml, 1)),
            (xml, |xml| set_preview(xml, 1)),
            ("<vmix><active>1</active></vmix>", |xml| {
                set_buses(xml, 1, 2)
            }),
            ("<vmix><version /></vmix>", |xml| put_preset(xml, "p")),
            (xml, |xml| place_input(xml, 1, "<input />")),
            (xml, |xml| remove_input(xml, 1)),
            (titled, |xml| remove_input(xml, 1)),
            (titled, |xml| set_attr(xml, 1, "volume", "1")),
            (titled, |xml| set_attr(xml, 2, "title", "C")),
            (titled, |xml| retitle_input(xml, 1, &Titles::same("C"))),
            (titled, |xml| set_text(xml, 1, "Headline.Text", "x")),
            (xml, |xml| set_master_attr(xml, "muted", "True")),
            ("<vmix />", |xml| set_master_attr(xml, "volume", "1")),
            (xml, |xml| put_overlay(xml, 2, Some(1))),
            (xml, |xml| put_output(xml, "output", 2, Shown::Preview)),
            // The row is of the other type, or unlike the captured ones.
            (outputs, |xml| put_output(xml, "output", 2, Shown::Preview)),
            (outputs, |xml| put_output(xml, "output", 1, Shown::Preview)),
            ("<vmix><inputs><unclosed></inputs></vmix>", |xml| {
                put_element(xml, "inputs", "")
            }),
        ];
        for (index, (document, write)) in writes.into_iter().enumerate() {
            let mut edited = document.to_owned();
            assert!(!write(&mut edited), "write {index}");
            assert_eq!(edited, document, "write {index}");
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
        let mut xml = document.clone();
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
            assert!(put_output(&mut xml, "output", 2, shown), "{shown:?}");
            let row = format!("<output type=\"output\" number=\"2\" {source} />");
            assert_eq!(xml, document.replace(baseline, &row), "{shown:?}");
            assert_eq!(output(&xml, "output", 2), OutputRow::Shows(shown));
        }
        assert_eq!(xml, document);

        // A row is found by its type and its number together.
        assert!(put_output(&mut xml, "fullscreen", 2, Shown::Input(1)));
        assert!(put_output(&mut xml, "output", 4, Shown::Mix(1)));
        assert!(put_output(&mut xml, "output", 3, Shown::Input(7)));
        assert!(xml.contains(
            "<output type=\"fullscreen\" number=\"1\" source=\"Output\" />\
             <output type=\"fullscreen\" number=\"2\" source=\"Input\" inputNumber=\"1\" />\
             <output type=\"output\" number=\"1\" source=\"Output\" ndi=\"True\" />\
             <output type=\"output\" number=\"2\" source=\"Output\" />\
             <output type=\"output\" number=\"3\" source=\"Input\" inputNumber=\"7\" />\
             <output type=\"output\" number=\"4\" source=\"Mix\" mix=\"1\" />"
        ));
        assert_eq!(output_inputs(&xml), [1, 7]);
        assert!(output_inputs(&document).is_empty());
        // A row names its number whether or not an input has it, and a
        // number where the source's name goes names no input.
        assert!(put_output(&mut xml, "output", 3, Shown::Input(197)));
        assert!(put_output(&mut xml, "fullscreen", 2, Shown::Number(39)));
        assert_eq!(output_inputs(&xml), [197]);
    }

    #[test]
    fn an_output_row_may_name_an_input_the_document_does_not_list() {
        // The document lists input 1 alone.
        let document = with_outputs();
        assert_eq!(unlisted_reference(&document), None);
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
            assert_eq!(unlisted_reference(&row(attributes)), None, "{attributes}");
        }
        // Several such rows at once, which the rows still name.
        let two = row("type=\"output\" number=\"2\" source=\"Input\" inputNumber=\"8\"").replace(
            "<output type=\"fullscreen\" number=\"2\" source=\"Output\" />",
            "<output type=\"fullscreen\" number=\"2\" source=\"Input\" inputNumber=\"9\" />",
        );
        assert_eq!(unlisted_reference(&two), None);
        assert_eq!(output_inputs(&two), [9, 8]);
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
        assert_eq!(mixes(&mixed), [2]);
        mixed
    }

    #[test]
    fn a_bus_or_an_overlay_on_an_unlisted_input_is_named_in_order() {
        let document = with_a_second_mix();
        assert_eq!(unlisted_reference(&document), None);
        // Program, Preview, the overlay channels, then the other mix's
        // Program and its Preview: each is named before those after it, and
        // the output never.
        let unlisted = [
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
        for (old, new, named) in unlisted.into_iter().rev() {
            let changed = xml.replace(old, new);
            assert_ne!(changed, xml, "{named}");
            xml = changed;
            assert_eq!(unlisted_reference(&xml).as_deref(), Some(named));
        }

        // A bus of a mix that is missing, empty or not a number names no
        // input, as a main bus does not.
        for bus in ["", "<active />", "<active></active>", "<active>x</active>"] {
            let xml = document.replace("<active>2</active></mix>", &format!("{bus}</mix>"));
            assert_ne!(xml, document, "{bus}");
            assert_eq!(unlisted_reference(&xml), None, "{bus}");
        }
        // The mixes are read in document order, whatever their numbers.
        let earlier = document.replace(
            "<mix number=\"2\">",
            "<mix number=\"3\"><preview>4</preview><active>3</active></mix><mix number=\"2\">",
        );
        assert_eq!(mixes(&earlier), [3, 2]);
        assert_eq!(
            unlisted_reference(&earlier).as_deref(),
            Some("<active> of mix 3 names input 3")
        );
        let later = earlier.replace("<active>3</active>", "<active>1</active>");
        assert_eq!(
            unlisted_reference(&later).as_deref(),
            Some("<preview> of mix 3 names input 4")
        );
    }

    #[test]
    fn no_write_puts_an_unlisted_input_on_a_bus_or_an_overlay() {
        // Inputs 1 and 2, Program 1 and Preview 2, the six outputs, and a
        // second mix with Preview 1 and Program 2.
        let document = XML
            .replace("</inputs>", &format!("</inputs>{OUTPUTS}"))
            .replace(
                "</vmix>",
                "<mix number=\"2\"><preview>1</preview><active>2</active></mix></vmix>",
            );
        assert_eq!(unlisted_reference(&document), None);
        let writes: [(&str, Write); 9] = [
            ("Program", |xml| set_program(xml, 9)),
            ("Preview", |xml| set_preview(xml, 9)),
            ("Program of both buses", |xml| set_buses(xml, 9, 1)),
            ("Preview of both buses", |xml| set_buses(xml, 2, 9)),
            ("input 0 on Preview", |xml| set_preview(xml, 0)),
            ("input 0 on both buses", |xml| set_buses(xml, 2, 0)),
            ("an overlay", |xml| put_overlay(xml, 1, Some(9))),
            ("Program of another mix", |xml| {
                set_mix_input(xml, 2, Bus::Program, 9)
            }),
            ("Preview of another mix", |xml| {
                set_mix_input(xml, 2, Bus::Preview, 0)
            }),
        ];
        for (what, write) in writes {
            let mut xml = document.clone();
            assert!(!write(&mut xml), "{what}");
            assert_eq!(xml, document, "{what}");
        }

        // The same writes of a listed input apply. An output's row takes any
        // number, as vMix writes it: `Mix=256` left `inputNumber="197"` and
        // `Mix=-1` left `source="39"` in a document of 22 inputs
        // (`output2-mix-sweep` and `output2-mix-negative-sweep` in
        // `output-parameters-20261208`). Each write leaves a document the
        // start check accepts.
        let mut xml = document.clone();
        let writes: [Write; 10] = [
            |xml| set_program(xml, 2),
            |xml| set_preview(xml, 1),
            |xml| set_buses(xml, 1, 2),
            |xml| put_overlay(xml, 1, Some(2)),
            |xml| set_mix_input(xml, 2, Bus::Program, 1),
            |xml| set_mix_input(xml, 2, Bus::Preview, 2),
            |xml| put_output(xml, "output", 2, Shown::Input(2)),
            |xml| put_output(xml, "output", 3, Shown::Input(197)),
            |xml| put_output(xml, "output", 4, Shown::Number(39)),
            // Clearing a channel names no input.
            |xml| put_overlay(xml, 2, None),
        ];
        for write in writes {
            assert!(write(&mut xml));
            assert_eq!(unlisted_reference(&xml), None);
        }
        assert_eq!(output_inputs(&xml), [2, 197]);
        assert_eq!(
            output(&xml, "output", 4),
            OutputRow::Shows(Shown::Number(39))
        );
        assert_eq!(overlay(&xml, 1), Some(2));
        assert_eq!(overlay(&xml, 2), None);
        assert_eq!(mix_input(&xml, 2, Bus::Program), Some(1));
        assert_eq!(mix_input(&xml, 2, Bus::Preview), Some(2));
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
        assert_eq!(mixes(document), [2]);
        assert_eq!(mix_input(document, 2, Bus::Preview), Some(1));
        assert_eq!(mix_input(document, 2, Bus::Program), Some(2));
        for bus in [Bus::Program, Bus::Preview] {
            assert!(has_mix_bus(document, 2, bus));
            // The main mix is no `<mix>`, and the document lists no other.
            for mix in [0, 1, 3] {
                assert!(!has_mix_bus(document, mix, bus), "mix {mix}");
                assert_eq!(mix_input(document, mix, bus), None, "mix {mix}");
            }
        }

        // `preview-input-mix` and `active-input-mix` put input 4 on each bus
        // of that mix, and the main buses stayed.
        let mut xml = document.to_owned();
        assert!(set_mix_input(&mut xml, 2, Bus::Preview, 4));
        assert_eq!(
            xml,
            document.replace("<preview>1</preview>", "<preview>4</preview>")
        );
        assert!(set_mix_input(&mut xml, 2, Bus::Program, 4));
        assert!(xml.ends_with(
            "<preview>2</preview><active>3</active>\
             <mix number=\"2\"><preview>4</preview><active>4</active></mix></vmix>"
        ));
        // A write to the main buses leaves the mix as it is.
        assert!(set_buses(&mut xml, 1, 4));
        assert_eq!((program(&xml), preview(&xml)), (Some(1), Some(4)));
        assert_eq!(mix_input(&xml, 2, Bus::Preview), Some(4));
        assert_eq!(mix_input(&xml, 2, Bus::Program), Some(4));
        // Every bus of another mix that names an input, Program first.
        assert_eq!(
            mix_inputs(document),
            [(2, Bus::Program, 2), (2, Bus::Preview, 1)]
        );
        assert_eq!(mix_inputs(XML), []);
        // A mix or an input the document does not list changes nothing.
        let before = xml.clone();
        assert!(!set_mix_input(&mut xml, 3, Bus::Preview, 1));
        assert!(!set_mix_input(&mut xml, 2, Bus::Preview, 5));
        assert_eq!(xml, before);

        // Mixes in document order, each with the buses it lists. A `<mix>`
        // without a number, or one that is not the root's, is none.
        let odd = "<vmix><inputs><input key=\"a\" number=\"1\" title=\"A\">A\
            <mix number=\"9\"><active>1</active></mix></input></inputs>\
            <mix number=\"3\"><active /></mix><mix number=\"2\"><preview></preview></mix>\
            <mix><active>1</active></mix></vmix>";
        assert_eq!(mixes(odd), [3, 2]);
        assert!(has_mix_bus(odd, 3, Bus::Program) && !has_mix_bus(odd, 3, Bus::Preview));
        assert!(has_mix_bus(odd, 2, Bus::Preview) && !has_mix_bus(odd, 2, Bus::Program));
        assert!(!has_mix_bus(odd, 9, Bus::Program));
        // An empty bus holds no input, and gains one as any element does.
        assert_eq!(mix_input(odd, 3, Bus::Program), None);
        assert_eq!(mix_input(odd, 2, Bus::Preview), None);
        let mut xml = odd.to_owned();
        assert!(set_mix_input(&mut xml, 3, Bus::Program, 1));
        assert!(set_mix_input(&mut xml, 2, Bus::Preview, 1));
        assert!(!set_mix_input(&mut xml, 2, Bus::Program, 1));
        assert!(xml.contains(
            "<mix number=\"3\"><active>1</active></mix>\
             <mix number=\"2\"><preview>1</preview></mix><mix><active>1</active></mix>"
        ));
    }

    #[test]
    fn an_output_row_keeps_its_own_quotes_and_spacing() {
        let mut xml = "<vmix><outputs><output type='output'  number='2'\n\
            source='Input' inputNumber='1'/></outputs></vmix>"
            .to_owned();
        assert_eq!(output(&xml, "output", 2), OutputRow::Shows(Shown::Input(1)));
        assert!(put_output(&mut xml, "output", 2, Shown::Preview));
        assert_eq!(
            xml,
            "<vmix><outputs><output type='output'  number='2'\nsource='Preview'/></outputs></vmix>"
        );
        assert!(put_output(&mut xml, "output", 2, Shown::Mix(2)));
        assert_eq!(
            xml,
            "<vmix><outputs><output type='output'  number='2'\nsource='Mix' mix=\"2\"/></outputs>\
             </vmix>"
        );
    }

    #[test]
    fn only_a_row_in_the_captured_shape_shows_a_source() {
        let document = with_outputs();
        assert_eq!(
            output(&document, "output", 2),
            OutputRow::Shows(Shown::Output)
        );
        assert_eq!(
            output(&document, "fullscreen", 1),
            OutputRow::Shows(Shown::Output)
        );
        // No such row: another number or type, a document without
        // `<outputs>` or one the scanner refuses, and rows that are not the
        // root's.
        for (xml, kind, number) in [
            (document.as_str(), "output", 5),
            (document.as_str(), "fullscreen", 3),
            (document.as_str(), "Output", 2),
            ("<vmix />", "output", 2),
            ("<vmix><outputs></vmix>", "output", 2),
            (
                "<vmix><mix><outputs><output type=\"output\" number=\"2\" source=\"Output\" />\
                 </outputs></mix></vmix>",
                "output",
                2,
            ),
        ] {
            assert_eq!(output(xml, kind, number), OutputRow::Missing, "{xml}");
        }
        // The first output's row carries `ndi` in every captured document.
        assert_eq!(output(&document, "output", 1), OutputRow::Unlike);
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
            let document = format!("<vmix><outputs><output {attributes} /></outputs></vmix>");
            assert_eq!(
                output(&document, "output", 2),
                OutputRow::Unlike,
                "{attributes}"
            );
            let mut edited = document.clone();
            assert!(
                !put_output(&mut edited, "output", 2, Shown::Preview),
                "{attributes}"
            );
            assert_eq!(edited, document, "{attributes}");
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
            assert!(scannable(accepted), "{accepted}");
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
            assert!(!scannable(refused), "{refused}");
        }
    }
}
