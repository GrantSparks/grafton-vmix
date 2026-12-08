//! Open vMix vocabularies: names vMix writes from a set this crate knows
//! only in part, such as an input's type.
//!
//! A vocabulary is an enum with one variant per recognised name and an
//! `Other` variant holding [`Unrecognised`] text. Reading text through
//! `From<&str>` or `From<String>` is the only way to build an `Other`, and
//! it gives a recognised name, in any ASCII case, its own variant, so equal
//! values are always the same variant and hash alike.

use std::fmt;

/// Text from vMix that a vocabulary does not recognise, kept as written.
/// Only the vocabularies build one, so it never holds a name they recognise.
///
/// [`InputKind`](crate::state::InputKind),
/// [`Playback`](crate::state::Playback),
/// [`TransitionEffect`](crate::state::TransitionEffect),
/// [`OutputKind`](crate::state::OutputKind) and
/// [`OutputSource`](crate::function::OutputSource) hold one in their
/// `Other` variant.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Unrecognised(String);

impl Unrecognised {
    /// The text as written.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Unrecognised {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl AsRef<str> for Unrecognised {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

/// A type that reads an open vocabulary: its recognised names, and the
/// variant that keeps any other text.
pub(crate) trait Vocabulary: Clone + 'static {
    /// Each recognised name, spelled as vMix writes it, with its value.
    const NAMES: &'static [(&'static str, Self)];

    /// The value that keeps text no name matches.
    fn unrecognised(text: Unrecognised) -> Self;
}

/// The value `text` names, comparing names ignoring ASCII case, or the
/// vocabulary's unrecognised value holding `text` as written.
pub(crate) fn read<T: Vocabulary>(text: impl AsRef<str> + Into<String>) -> T {
    T::NAMES
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(text.as_ref()))
        .map_or_else(
            || T::unrecognised(Unrecognised(text.into())),
            |(_, value)| value.clone(),
        )
}

/// Give a vocabulary enum, written out with unit variants for its
/// recognised names and `Other(Unrecognised)`, its names and the shared
/// conversions: `as_str`, `From<&str>`, `From<String>`, `Display` and
/// `From<T> for String`. The enum's JSON is its text, through `String`.
macro_rules! vocabulary {
    ($name:ident { $($variant:ident = $text:literal),+ $(,)? }) => {
        impl $crate::vocabulary::Vocabulary for $name {
            const NAMES: &'static [(&'static str, Self)] = &[$(($text, Self::$variant)),+];

            fn unrecognised(text: $crate::vocabulary::Unrecognised) -> Self {
                Self::Other(text)
            }
        }

        impl $name {
            /// The name as vMix spells it, or unrecognised text as written.
            #[must_use]
            pub fn as_str(&self) -> &str {
                match self {
                    $(Self::$variant => $text,)+
                    Self::Other(text) => text.as_str(),
                }
            }
        }

        impl From<&str> for $name {
            /// The variant `text` names, ignoring ASCII case, or `Other`
            /// with `text` as written.
            fn from(text: &str) -> Self {
                $crate::vocabulary::read(text)
            }
        }

        impl From<String> for $name {
            /// The variant `text` names, ignoring ASCII case, or `Other`
            /// with `text` as written.
            fn from(text: String) -> Self {
                $crate::vocabulary::read(text)
            }
        }

        impl ::std::fmt::Display for $name {
            /// The name as vMix spells it, or unrecognised text as written.
            fn fmt(&self, f: &mut ::std::fmt::Formatter<'_>) -> ::std::fmt::Result {
                f.write_str(self.as_str())
            }
        }

        impl From<$name> for String {
            fn from(value: $name) -> Self {
                value.as_str().to_owned()
            }
        }
    };
}

pub(crate) use vocabulary;
