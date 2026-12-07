//! Minimal vMix state documents for tests.

use std::fmt::Write as _;

use super::xml::{self, OVERLAY_CHANNELS};

/// A builder for minimal, well-formed vMix state documents.
///
/// The document follows the element order and attributes of
/// [`BASELINE_XML`](super::BASELINE_XML): version `29.0.0.47`, edition
/// `Max`, the inputs, sixteen empty overlays, the buses, the four default
/// transition buttons (Fade 500 ms, Merge, Wipe and CubeZoom 1000 ms), and a
/// master audio bus. Inputs are numbered from 1 in the order they are added,
/// written as the simulator writes inputs it adds, with GUID-shaped keys.
/// Program defaults to input 1 and Preview to input 2, or to input 1 while
/// there are fewer than two inputs.
///
/// ```
/// use grafton_vmix::sim::{ClockMode, Document, SimServer};
///
/// # #[tokio::main(flavor = "current_thread")]
/// # async fn main() -> std::io::Result<()> {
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
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Document {
    /// Each input's type and title, in number order.
    inputs: Vec<(String, String)>,
    program: Option<u32>,
    preview: Option<u32>,
}

impl Document {
    /// An empty document: no inputs, Program and Preview on input 1.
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

    /// Put input `number` on Program.
    #[must_use]
    pub fn program(mut self, number: u32) -> Self {
        self.program = Some(number);
        self
    }

    /// Put input `number` on Preview.
    #[must_use]
    pub fn preview(mut self, number: u32) -> Self {
        self.preview = Some(number);
        self
    }

    /// The document as vMix sends it in reply to `XML`, ending in CRLF.
    #[must_use]
    pub fn to_xml(&self) -> String {
        let mut document =
            String::from("<vmix><version>29.0.0.47</version><edition>Max</edition><inputs>");
        for (number, (input_type, title)) in (1_u32..).zip(&self.inputs) {
            let key = xml::generated_key(number.into());
            document.push_str(&xml::input_element(&key, number, input_type, title));
        }
        document.push_str("</inputs><overlays>");
        for number in 1..=OVERLAY_CHANNELS {
            let _ = write!(document, "<overlay number=\"{number}\" />");
        }
        let program = self.program.unwrap_or(1);
        let preview = self
            .preview
            .unwrap_or(if self.inputs.len() < 2 { 1 } else { 2 });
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
