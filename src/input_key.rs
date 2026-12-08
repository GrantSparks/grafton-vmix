//! Input-key identity shared by state and preset readers.

use std::hash::{Hash, Hasher};

/// An input key and its normalized GUID when it has one.
#[derive(Clone, Copy)]
pub(crate) struct InputKey<'a> {
    text: &'a str,
    guid: Option<u128>,
}

impl<'a> InputKey<'a> {
    pub(crate) fn new(text: &'a str) -> Option<Self> {
        (!text.is_empty()).then(|| Self {
            text,
            guid: guid(text),
        })
    }

    pub(crate) fn as_str(self) -> &'a str {
        self.text
    }

    pub(crate) fn is_guid(self) -> bool {
        self.guid.is_some()
    }

    /// Whether the key spells the all-zero GUID, in any of the forms and
    /// cases [`InputKey`] reads as one GUID.
    pub(crate) fn is_null(self) -> bool {
        self.guid == Some(0)
    }

    pub(crate) fn matches(self, other: &str) -> bool {
        InputKey::new(other) == Some(self)
    }
}

impl PartialEq for InputKey<'_> {
    fn eq(&self, other: &Self) -> bool {
        match (self.guid, other.guid) {
            (Some(left), Some(right)) => left == right,
            (None, None) => self.text.eq_ignore_ascii_case(other.text),
            _ => false,
        }
    }
}

impl Eq for InputKey<'_> {}

impl Hash for InputKey<'_> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.guid.hash(state);
        if self.guid.is_none() {
            for byte in self.text.bytes() {
                state.write_u8(byte.to_ascii_lowercase());
            }
        }
    }
}

/// The five forms .NET writes a GUID in. `h` stands for one hexadecimal
/// digit, in either case, and every other character for itself.
const GUID_FORMS: [&str; 5] = [
    "hhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhh",
    "hhhhhhhh-hhhh-hhhh-hhhh-hhhhhhhhhhhh",
    "{hhhhhhhh-hhhh-hhhh-hhhh-hhhhhhhhhhhh}",
    "(hhhhhhhh-hhhh-hhhh-hhhh-hhhhhhhhhhhh)",
    "{0xhhhhhhhh,0xhhhh,0xhhhh,{0xhh,0xhh,0xhh,0xhh,0xhh,0xhh,0xhh,0xhh}}",
];

/// The GUID `text` spells, as the number its 32 hexadecimal digits write.
/// `text` is an `Input` token or an input's key, and spells a GUID when,
/// without the Unicode white space around it, it is in one of
/// [`GUID_FORMS`].
fn guid(text: &str) -> Option<u128> {
    let text = text.trim();
    GUID_FORMS
        .iter()
        .filter(|form| form.len() == text.len())
        .find_map(|form| {
            let mut digits = 0_u128;
            for (expected, byte) in form.bytes().zip(text.bytes()) {
                if expected == b'h' {
                    digits = (digits << 4) | u128::from(char::from(byte).to_digit(16)?);
                } else if expected != byte {
                    return None;
                }
            }
            Some(digits)
        })
}
