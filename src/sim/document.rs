//! Minimal vMix state documents for tests.

use std::fmt::Write as _;

use super::{
    switcher::MINIMUM_INPUTS,
    xml::{self, OVERLAY_CHANNELS},
};

/// A builder for minimal, well-formed vMix state documents that the
/// simulator serves: inputs numbered from 1 in the order they are added, at
/// least two of them, Program on input 1 and Preview on input 2 unless
/// [`program`](Document::program) and [`preview`](Document::preview) say
/// otherwise.
///
/// A document with fewer than two inputs is written with Blank
/// placeholders, numbered after the inputs added, so the default buses
/// always name listed inputs. The simulator refuses a document whose
/// Program, Preview or an overlay names an input the document does not
/// list, so [`program`](Document::program) and
/// [`preview`](Document::preview) must name a listed input or a placeholder.
///
/// The document holds version `29.0.0.47`, edition `Max`, the inputs, the
/// six outputs, each showing `Output`, sixteen empty overlays, the buses,
/// the four default transition buttons (Fade 500 ms, Merge, Wipe and
/// CubeZoom 1000 ms), and a master audio bus. Inputs are written as the
/// simulator writes inputs it adds, with GUID-shaped keys.
///
/// ```
/// use grafton_vmix::sim::{ClockMode, Document, SimServer};
///
/// # #[tokio::main(flavor = "current_thread")]
/// # async fn main() -> Result<(), grafton_vmix::sim::StartError> {
/// let xml = Document::new()
///     .input("Colour", "Red")
///     .input("Colour", "Blue & Green")
///     .preview(2)
///     .to_xml();
/// assert!(xml.contains(r#"number="2" type="Colour" title="Blue &amp; Green""#));
///
/// let sim = SimServer::builder()
///     .xml(xml.as_str())
///     .clock(ClockMode::Manual)
///     .start()
///     .await?;
/// assert_eq!(sim.xml().await, xml);
/// # Ok(())
/// # }
/// ```
///
/// # Evidence
///
/// The element order and attributes follow
/// [`BASELINE_XML`](super::BASELINE_XML). The outputs are the rows every
/// captured document lists, the two fullscreen outputs and outputs 1 to 4,
/// so the `SetOutput…` functions change a built document as they change a
/// captured one. The placeholders are Blank inputs titled as the baseline
/// titles them, since vMix keeps two inputs listed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Document {
    /// Each input's type and title, in number order.
    inputs: Vec<(String, String)>,
    program: Option<u32>,
    preview: Option<u32>,
}

impl Document {
    /// An empty document: no inputs of its own, so two Blank placeholders,
    /// with Program on input 1 and Preview on input 2.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Append an input of vMix type `input_type`, such as `Colour`, `NDI` or
    /// `GT`, titled `title`. Its number is its position, counting from 1.
    #[must_use]
    pub fn input(mut self, input_type: &str, title: &str) -> Self {
        self.inputs.push((input_type.to_owned(), title.to_owned()));
        self
    }

    /// Put input `number` on Program. The simulator refuses the document
    /// when `number` is not a listed input.
    #[must_use]
    pub fn program(mut self, number: u32) -> Self {
        self.program = Some(number);
        self
    }

    /// Put input `number` on Preview. The simulator refuses the document
    /// when `number` is not a listed input.
    #[must_use]
    pub fn preview(mut self, number: u32) -> Self {
        self.preview = Some(number);
        self
    }

    /// The document as vMix sends it in reply to `XML`, ending in CRLF.
    /// Fewer than two inputs are made up to two with Blank placeholders.
    #[must_use]
    pub fn to_xml(&self) -> String {
        let mut document =
            String::from("<vmix><version>29.0.0.47</version><edition>Max</edition><inputs>");
        for (number, (input_type, title)) in (1_u32..).zip(&self.inputs) {
            let key = xml::generated_key(number.into());
            document.push_str(&xml::input_element(
                &key,
                number,
                input_type,
                &xml::Titles::same(title),
            ));
        }
        // vMix keeps two inputs listed: the placeholders are Blank inputs
        // titled as the captured baseline titles them.
        let listed = u32::try_from(self.inputs.len()).unwrap_or(u32::MAX);
        for number in listed.saturating_add(1)..=MINIMUM_INPUTS {
            let key = xml::generated_key(number.into());
            document.push_str(&xml::input_element(
                &key,
                number,
                "Blank",
                &xml::Titles::same("Blank"),
            ));
        }
        document.push_str("</inputs>");
        document.push_str(xml::OUTPUTS);
        document.push_str("<overlays>");
        for number in 1..=OVERLAY_CHANNELS {
            let _ = write!(document, "<overlay number=\"{number}\" />");
        }
        let program = self.program.unwrap_or(1);
        let preview = self.preview.unwrap_or(2);
        let _ = write!(
            document,
            "</overlays><preview>{preview}</preview><active>{program}</active>\
             <fadeToBlack>False</fadeToBlack><transitions>\
             <transition number=\"1\" effect=\"Fade\" duration=\"500\" />\
             <transition number=\"2\" effect=\"Merge\" duration=\"1000\" />\
             <transition number=\"3\" effect=\"Wipe\" duration=\"1000\" />\
             <transition number=\"4\" effect=\"CubeZoom\" duration=\"1000\" />\
             </transitions><recording>False</recording><external>False</external>\
             <streaming>False</streaming><playList>False</playList>\
             <multiCorder>False</multiCorder><fullscreen>False</fullscreen>\
             <audio><master volume=\"100\" muted=\"False\" meterF1=\"0\" meterF2=\"0\" \
             headphonesVolume=\"100\" /></audio></vmix>\r\n"
        );
        document
    }
}
