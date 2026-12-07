//! String-level reading and editing of the vMix XML state document.
//!
//! The simulator edits the captured document in place, so every byte it does
//! not change is served exactly as captured. These helpers find elements and
//! attributes by their literal text, which is enough for the documents vMix
//! writes.

use std::ops::Range;

/// The overlay channels a vMix document lists.
pub(super) const OVERLAY_CHANNELS: u32 = 16;

/// Escape text for an XML attribute value or element content.
pub(super) fn escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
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

/// The contents of the first element `name`.
pub(super) fn element(xml: &str, name: &str) -> Option<String> {
    let start = xml.find(&format!("<{name}>"))? + name.len() + 2;
    let end = xml[start..].find(&format!("</{name}>"))? + start;
    Some(xml[start..end].to_owned())
}

/// Replace the contents of the first element `name`, preserving the rest
/// verbatim. A document without the element is left unchanged.
pub(super) fn put_element(xml: &mut String, name: &str, value: &str) {
    if let Some(start) = xml
        .find(&format!("<{name}>"))
        .map(|start| start + name.len() + 2)
        && let Some(end) = xml[start..].find(&format!("</{name}>"))
    {
        xml.replace_range(start..start + end, value);
    }
}

/// The value of a `True`/`False` element such as `fadeToBlack`: `None` when
/// the element is missing or holds anything else.
pub(super) fn flag(xml: &str, name: &str) -> Option<bool> {
    match element(xml, name).as_deref() {
        Some("True") => Some(true),
        Some("False") => Some(false),
        _ => None,
    }
}

/// `value` as the document writes a boolean: `True` or `False`.
pub(super) fn boolean(value: bool) -> &'static str {
    if value { "True" } else { "False" }
}

/// The value of boolean attribute `key` of input `number`: `None` when the
/// input or the attribute is missing or holds anything else.
pub(super) fn input_flag(xml: &str, number: u32, key: &str) -> Option<bool> {
    match input(xml, number)
        .and_then(|header| attr(&header, key))
        .as_deref()
    {
        Some("True") => Some(true),
        Some("False") => Some(false),
        _ => None,
    }
}

/// The value of boolean attribute `key` of the master audio bus.
pub(super) fn master_flag(xml: &str, key: &str) -> Option<bool> {
    match master_attr(xml, key).as_deref() {
        Some("True") => Some(true),
        Some("False") => Some(false),
        _ => None,
    }
}

/// Whether the document lists audio bus `letter`, such as `A`.
pub(super) fn has_bus(xml: &str, letter: char) -> bool {
    xml.contains(&format!("<bus{letter} ")) || xml.contains(&format!("<bus{letter}>"))
}

/// The input on Program, if the document names one.
pub(super) fn program(xml: &str) -> Option<u32> {
    bus(xml, "active")
}

/// The input on Preview, if the document names one.
pub(super) fn preview(xml: &str) -> Option<u32> {
    bus(xml, "preview")
}

/// Put `input` on Program.
pub(super) fn set_program(xml: &mut String, input: u32) {
    put_element(xml, "active", &input.to_string());
}

/// Put `input` on Preview.
pub(super) fn set_preview(xml: &mut String, input: u32) {
    put_element(xml, "preview", &input.to_string());
}

/// The input number in element `name`, if it holds one.
fn bus(xml: &str, name: &str) -> Option<u32> {
    element(xml, name)?.parse().ok()
}

/// The value of attribute `key` in `text`, the inside of a start tag, as
/// written: entities are not decoded.
fn raw_attr<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    let pattern = format!("{key}=\"");
    let start = text
        .match_indices(&pattern)
        .find(|(at, _)| *at == 0 || text[..*at].ends_with(char::is_whitespace))?
        .0
        + pattern.len();
    text[start..].split('"').next()
}

/// The value of attribute `key` in `text`, the inside of a start tag, with
/// its entities decoded.
pub(super) fn attr(text: &str, key: &str) -> Option<String> {
    raw_attr(text, key).map(unescape)
}

/// The inside of every input's start tag, in document order: the text
/// between `<input ` and `>`.
pub(super) fn inputs(xml: &str) -> Vec<String> {
    xml.split("<input ")
        .skip(1)
        .filter_map(|part| part.find('>').map(|end| part[..end].to_owned()))
        .collect()
}

/// Whether the input start tag `header` carries number `number`.
fn has_number(header: &str, number: u32) -> bool {
    attr(header, "number").as_deref() == Some(number.to_string().as_str())
}

/// The start tag of the first input numbered `number`.
pub(super) fn input(xml: &str, number: u32) -> Option<String> {
    inputs(xml)
        .into_iter()
        .find(|header| has_number(header, number))
}

/// The highest number among the input start tags `inputs`, or 0.
pub(super) fn highest_number(inputs: &[String]) -> u32 {
    inputs
        .iter()
        .filter_map(|input| attr(input, "number")?.parse::<u32>().ok())
        .max()
        .unwrap_or(0)
}

/// The byte range of the whole element of the input numbered `number`.
pub(super) fn input_range(xml: &str, number: u32) -> Option<Range<usize>> {
    for (start, _) in xml.match_indices("<input ") {
        let header_end = start + xml[start..].find('>')?;
        let header = &xml[start..header_end];
        if !has_number(header, number) {
            continue;
        }
        let end = if header.ends_with('/') {
            header_end + 1
        } else {
            header_end + 1 + xml[header_end + 1..].find("</input>")? + "</input>".len()
        };
        return Some(start..end);
    }
    None
}

/// The GUID-shaped key of the `index`th input key the simulator generates.
pub(super) fn generated_key(index: u64) -> String {
    format!("00000000-0000-4000-8000-{index:012x}")
}

/// An input element as vMix adds it: of type `kind`, titled `title`, and
/// paused.
pub(super) fn input_element(key: &str, number: u32, kind: &str, title: &str) -> String {
    let kind = escape(kind);
    let title = escape(title);
    format!(
        "<input key=\"{key}\" number=\"{number}\" type=\"{kind}\" title=\"{title}\" \
         shortTitle=\"{title}\" state=\"Paused\" position=\"0\" duration=\"0\" \
         loop=\"False\">{title}</input>"
    )
}

/// The number a new Colour input takes: that of the first Blank input,
/// which it replaces, or one more than the highest number.
pub(super) fn next_colour_number(xml: &str) -> u32 {
    let list = inputs(xml);
    list.iter()
        .find(|input| attr(input, "type").as_deref() == Some("Blank"))
        .and_then(|input| attr(input, "number"))
        .and_then(|number| number.parse().ok())
        .unwrap_or_else(|| highest_number(&list) + 1)
}

/// Number the inputs 1, 2, 3 and so on, in document order.
pub(super) fn renumber_inputs(xml: &mut String) {
    const NUMBER: &str = " number=\"";
    let replacements: Vec<_> = xml
        .match_indices("<input ")
        .enumerate()
        .filter_map(|(index, (start, _))| {
            let header_end = start + xml[start..].find('>')?;
            let number_start = start + xml[start..header_end].find(NUMBER)? + NUMBER.len();
            let number_end = number_start + xml[number_start..header_end].find('"')?;
            Some((number_start..number_end, (index + 1).to_string()))
        })
        .collect();
    for (range, number) in replacements.into_iter().rev() {
        xml.replace_range(range, &number);
    }
}

/// Record `path` as the document's preset, adding a `<preset>` element
/// before the inputs when there is none.
pub(super) fn put_preset(xml: &mut String, path: &str) {
    let path = escape(path);
    if element(xml, "preset").is_some() {
        put_element(xml, "preset", &path);
    } else if let Some(at) = xml.find("<inputs>") {
        xml.insert_str(at, &format!("<preset>{path}</preset>"));
    }
}

/// Whether input `number` has a `<text>` field `name`.
pub(super) fn has_text(xml: &str, number: u32, name: &str) -> bool {
    input_range(xml, number).is_some_and(|range| {
        xml[range].split("<text ").skip(1).any(|field| {
            attr(field.split('>').next().unwrap_or(""), "name").as_deref() == Some(name)
        })
    })
}

/// Replace the text of the `<text>` field `name` of input `number`.
pub(super) fn set_text(xml: &mut String, number: u32, name: &str, value: &str) {
    let Some(range) = input_range(xml, number) else {
        return;
    };
    let input = &xml[range.start..range.end];
    let text_range = input.match_indices("<text ").find_map(|(start, _)| {
        let header_end = start + input[start..].find('>')?;
        if attr(&input[start..header_end], "name").as_deref() != Some(name) {
            return None;
        }
        let text_start = header_end + 1;
        let text_end = text_start + input[text_start..].find("</text>")?;
        Some(range.start + text_start..range.start + text_end)
    });
    if let Some(range) = text_range {
        xml.replace_range(range, &escape(value));
    }
}

/// Set attribute `key` of input `number` to `value`, which must already be
/// escaped. An input without the attribute is left unchanged.
pub(super) fn set_attr(xml: &mut String, number: u32, key: &str, value: &str) {
    let Some(header) = input(xml, number) else {
        return;
    };
    let Some(offset) = xml.find(&format!("<input {header}")) else {
        return;
    };
    let Some(start) = header.find(&format!("{key}=\"")) else {
        return;
    };
    let start = offset + "<input ".len() + start + key.len() + 2;
    if let Some(end) = xml[start..].find('"') {
        xml.replace_range(start..start + end, value);
    }
}

/// Replace the text inside input `number`'s element, up to the next tag,
/// with `body`, which must already be escaped. A self-closing input has no
/// body to replace.
pub(super) fn set_input_body(xml: &mut String, number: u32, body: &str) {
    let Some(header) = input(xml, number).filter(|header| !header.ends_with('/')) else {
        return;
    };
    let Some(start) = xml.find(&format!("<input {header}>")) else {
        return;
    };
    let text_start = start + "<input ".len() + header.len() + 1;
    if let Some(end) = xml[text_start..].find('<') {
        xml.replace_range(text_start..text_start + end, body);
    }
}

/// Set attribute `key` of the first element `name` to `value`.
pub(super) fn set_named_attr(xml: &mut String, name: &str, key: &str, value: &str) {
    let Some(start) = xml.find(&format!("<{name} ")) else {
        return;
    };
    let Some(end) = xml[start..].find('>') else {
        return;
    };
    let tag = &xml[start..start + end];
    let Some(offset) = tag.find(&format!(" {key}=\"")) else {
        return;
    };
    let value_start = start + offset + key.len() + 3;
    let Some(value_end) = xml[value_start..].find('"') else {
        return;
    };
    xml.replace_range(value_start..value_start + value_end, value);
}

/// Attribute `key` of the master audio bus.
pub(super) fn master_attr(xml: &str, key: &str) -> Option<String> {
    attr(xml.split("<master ").nth(1)?, key)
}

/// The duration in milliseconds of transition button `slot`, such as `"2"`.
pub(super) fn transition_duration(xml: &str, slot: &str) -> Option<u64> {
    xml.split("<transition ")
        .skip(1)
        .find(|part| attr(part, "number").as_deref() == Some(slot))
        .and_then(|part| attr(part, "duration"))
        .and_then(|value| value.parse().ok())
}

/// Whether the document lists overlay `channel`.
pub(super) fn has_overlay(xml: &str, channel: u32) -> bool {
    xml.contains(&format!("<overlay number=\"{channel}\""))
}

/// The input on overlay `channel`, if any.
pub(super) fn overlay(xml: &str, channel: u32) -> Option<u32> {
    let key = format!("<overlay number=\"{channel}\"");
    let rest = xml.split_once(&key)?.1;
    if rest.starts_with(" />") {
        return None;
    }
    rest.strip_prefix('>')?.split('<').next()?.parse().ok()
}

/// Put `input` on overlay `channel`, or clear the channel with `None`.
pub(super) fn put_overlay(xml: &mut String, channel: u32, input: Option<u32>) {
    let key = format!("<overlay number=\"{channel}\"");
    let Some(start) = xml.find(&key) else {
        return;
    };
    let Some(tag_end) = xml[start..].find('>').map(|end| start + end + 1) else {
        return;
    };
    // An empty channel is self-closing; only an occupied one has a closing
    // tag, and a later channel's must not be taken for it.
    let end = if xml[..tag_end].ends_with("/>") {
        tag_end
    } else if let Some(end) = xml[tag_end..].find("</overlay>") {
        tag_end + end + "</overlay>".len()
    } else {
        return;
    };
    let replacement = input.map_or_else(
        || format!("{key} />"),
        |input| format!("{key}>{input}</overlay>"),
    );
    xml.replace_range(start..end, &replacement);
}

/// The number of the input `value` names by number, key or title.
pub(super) fn resolve(xml: &str, value: &str) -> Option<u32> {
    inputs(xml)
        .iter()
        .find(|input| {
            attr(input, "number").as_deref() == Some(value)
                || attr(input, "key").as_deref() == Some(value)
                || attr(input, "title").as_deref() == Some(value)
        })
        .and_then(|input| attr(input, "number"))
        .and_then(|number| number.parse().ok())
}

/// The text an `XMLTEXT` query for `path` reads, as written in the
/// document, entities not decoded: an input attribute, such as
/// `vmix/inputs/input[1]/@title`, or an element's contents.
pub(super) fn xmltext(xml: &str, path: &str) -> Option<String> {
    if let Some(selector) = path.strip_prefix("vmix/inputs/input[") {
        let (number, attribute) = selector.split_once("]/@")?;
        let number = number.parse::<usize>().ok()?;
        let list = inputs(xml);
        return raw_attr(list.get(number.checked_sub(1)?)?, attribute).map(str::to_owned);
    }
    element(xml, path.strip_prefix("vmix/").unwrap_or(path))
}

#[cfg(test)]
mod tests {
    use super::*;

    const XML: &str = "<vmix><inputs>\
        <input key=\"a\" number=\"1\" type=\"Colour\" title=\"A\" volume=\"100\">A</input>\
        <input key=\"b\" number=\"2\" type=\"Blank\" title=\"B\" />\
        </inputs><overlays><overlay number=\"1\" /><overlay number=\"2\">1</overlay></overlays>\
        <preview>2</preview><active>1</active><fadeToBlack>False</fadeToBlack></vmix>";

    #[test]
    fn buses_and_flags_read_their_elements() {
        let mut xml = XML.to_owned();
        assert_eq!((program(&xml), preview(&xml)), (Some(1), Some(2)));
        set_program(&mut xml, 2);
        set_preview(&mut xml, 1);
        assert_eq!((program(&xml), preview(&xml)), (Some(2), Some(1)));
        assert_eq!(flag(&xml, "fadeToBlack"), Some(false));
        assert_eq!(flag(&xml, "streaming"), None);
        assert_eq!(program("<vmix />"), None);
    }

    #[test]
    fn overlays_round_trip_between_empty_and_occupied() {
        let mut xml = XML.to_owned();
        assert_eq!(overlay(&xml, 1), None);
        assert_eq!(overlay(&xml, 2), Some(1));
        assert!(has_overlay(&xml, 2) && !has_overlay(&xml, 3));
        put_overlay(&mut xml, 1, Some(2));
        put_overlay(&mut xml, 2, None);
        assert!(xml.contains("<overlay number=\"1\">2</overlay><overlay number=\"2\" />"));
    }

    #[test]
    fn inputs_are_found_edited_and_renumbered_in_place() {
        let mut xml = XML.to_owned();
        assert_eq!(resolve(&xml, "B"), Some(2));
        assert_eq!(resolve(&xml, "a"), Some(1));
        assert_eq!(next_colour_number(&xml), 2);
        set_attr(&mut xml, 1, "volume", "6.25");
        set_input_body(&mut xml, 1, "Renamed");
        assert!(xml.contains("volume=\"6.25\">Renamed</input>"));
        let range = input_range(&xml, 1).expect("input 1");
        xml.replace_range(range, "");
        renumber_inputs(&mut xml);
        assert_eq!(inputs(&xml).len(), 1);
        assert!(has_number(&inputs(&xml)[0], 1));
        assert_eq!(
            xmltext(&xml, "vmix/inputs/input[1]/@title").as_deref(),
            Some("B")
        );
        assert_eq!(xmltext(&xml, "vmix/active").as_deref(), Some("1"));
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
        set_text(&mut xml, 1, "Headline.Text", "A & B");
        assert!(xml.contains(">A &amp; B</text>"));
    }
}
