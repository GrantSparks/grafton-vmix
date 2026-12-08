use super::*;

/// A small preset in the saved shape: top-level inputs under `<XML>`, a
/// source input whose `ShaderSource` is the null key and which has a child
/// element with its own `Key`, two virtual inputs that reach it through
/// different fields, and an unrelated title input.
const SAMPLE: &str = r#"<XML>
  <Version>9</Version>
  <Input Type="4000" Key="source-1" State="2" Positions="0,0,1,1"
         OriginalTitle="STUDIO-PC (Feed 1)"
         ShaderSource="00000000-0000-0000-0000-000000000000"
         PTZProvider="Example PTZ" PTZConnection="192.0.2.21"
         NDISourceName="STUDIO-PC (Feed 1)">
    <overlay index="0" Key="0" />
  </Input>
  <Output Type="0" />
  <Input Type="22" Key="virtual-wide" Title="Feed 1 Wide"
         OriginalTitle="STUDIO-PC (Feed 1)"
         VirtualInputKey="source-1" ShaderSource="source-1"
         PTZProvider="" PTZConnection="" />
  <Input Type="22" Key="virtual-close" Title="Feed 1 Close"
         VirtualInputKey="00000000-0000-0000-0000-000000000000"
         ShaderSource="source-1" />
  <Input Type="2" Key="lower-third" Title="Lower Third" />
</XML>"#;

fn sample() -> Preset {
    Preset::parse(SAMPLE).unwrap()
}

#[test]
fn reads_every_top_level_input_in_order() {
    let preset = sample();
    assert_eq!(preset.version.as_deref(), Some("9"));
    let keys: Vec<&str> = preset.inputs.iter().map(|i| i.key.as_str()).collect();
    assert_eq!(
        keys,
        ["source-1", "virtual-wide", "virtual-close", "lower-third"]
    );
    let virtuals = preset
        .inputs
        .iter()
        .filter(|i| i.kind == Some(InputKind::Virtual))
        .count();
    assert_eq!(virtuals, 2);
    assert_eq!(Preset::parse_strict(SAMPLE), Ok(preset));
}

#[test]
fn a_child_elements_key_is_not_the_inputs_key() {
    let preset = sample();
    assert!(preset.input("source-1").is_some());
    assert!(preset.input("0").is_none());
}

#[test]
fn reads_the_structured_fields_of_a_source_input() {
    let preset = sample();
    let source = preset.input("source-1").unwrap();
    assert!(
        matches!(&source.kind, Some(InputKind::Other(code)) if code.as_str() == "4000"),
        "{:?}",
        source.kind
    );
    assert_eq!(source.title, None);
    assert_eq!(source.original_title.as_deref(), Some("STUDIO-PC (Feed 1)"));
    assert_eq!(source.ptz_provider.as_deref(), Some("Example PTZ"));
    assert_eq!(source.ptz_connection.as_deref(), Some("192.0.2.21"));
    assert_eq!(
        source.ndi_source_name.as_deref(),
        Some("STUDIO-PC (Feed 1)")
    );
}

#[test]
fn the_null_key_is_no_reference() {
    let preset = sample();
    let source = preset.input("source-1").unwrap();
    assert_eq!(source.shader_source, None);
    assert_eq!(source.source_reference(), None);
    assert!(preset.source_of(source).is_none());

    // Every spelling `InputKey` reads as one GUID; the zero GUID has no
    // letters, so only the whitespace around it varies.
    let forms = [
        "00000000000000000000000000000000",
        "00000000-0000-0000-0000-000000000000",
        "{00000000-0000-0000-0000-000000000000}",
        "(00000000-0000-0000-0000-000000000000)",
        "{0x00000000,0x0000,0x0000,{0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00}}",
    ];
    for form in forms {
        for padded in [form.to_owned(), format!(" \t{form}\r\n ")] {
            let text = format!(
                r#"<XML><Input Key="a" VirtualInputKey="{padded}" ShaderSource="source-1" />
                   <Input Key="b" ShaderSource="{padded}" /></XML>"#
            );
            let preset = Preset::parse(&text).unwrap();
            let first = &preset.inputs[0];
            assert_eq!(first.virtual_input_key, None, "{padded:?}");
            assert_eq!(
                first.source_reference(),
                Some(SourceReference {
                    key: "source-1".to_owned(),
                    field: ReferenceField::ShaderSource,
                }),
                "{padded:?}"
            );
            let second = &preset.inputs[1];
            assert_eq!(second.shader_source, None, "{padded:?}");
            assert_eq!(second.source_reference(), None, "{padded:?}");
        }
    }
}

#[test]
fn a_non_zero_guid_is_still_a_reference() {
    let preset = Preset::parse(
        r#"<XML><Input Key="a" VirtualInputKey="{00000000-0000-0000-0000-000000000001}"
            ShaderSource="00000000000000000000000000000010" /></XML>"#,
    )
    .unwrap();
    let input = &preset.inputs[0];
    assert_eq!(
        input.virtual_input_key.as_deref(),
        Some("{00000000-0000-0000-0000-000000000001}")
    );
    assert_eq!(
        input.shader_source.as_deref(),
        Some("00000000000000000000000000000010")
    );
}

#[test]
fn a_virtual_input_references_its_source_by_virtual_input_key() {
    let preset = sample();
    let wide = preset.input("virtual-wide").unwrap();
    assert_eq!(wide.kind, Some(InputKind::Virtual));
    assert_eq!(
        wide.source_reference(),
        Some(SourceReference {
            key: "source-1".to_owned(),
            field: ReferenceField::VirtualInputKey,
        })
    );
    assert_eq!(wide.ptz_provider, None);
    assert_eq!(wide.ptz_connection, None);
}

#[test]
fn a_null_virtual_input_key_falls_back_to_shader_source() {
    let preset = sample();
    let close = preset.input("virtual-close").unwrap();
    assert_eq!(close.virtual_input_key, None);
    assert_eq!(
        close.source_reference(),
        Some(SourceReference {
            key: "source-1".to_owned(),
            field: ReferenceField::ShaderSource,
        })
    );
}

#[test]
fn virtual_input_key_takes_precedence_over_shader_source() {
    let preset = Preset::parse(
        r#"<XML><Input Type="22" Key="v" VirtualInputKey="first" ShaderSource="second" /></XML>"#,
    )
    .unwrap();
    let reference = preset.inputs[0].source_reference().unwrap();
    assert_eq!(reference.key, "first");
    assert_eq!(reference.field, ReferenceField::VirtualInputKey);
}

#[test]
fn source_of_follows_the_reference_to_another_input() {
    let preset = sample();
    for key in ["virtual-wide", "virtual-close"] {
        let virtual_input = preset.input(key).unwrap();
        let source = preset.source_of(virtual_input).unwrap();
        assert_eq!(source.key, "source-1");
        assert_eq!(source.ptz_connection.as_deref(), Some("192.0.2.21"));
    }
    let lower_third = preset.input("lower-third").unwrap();
    assert!(preset.source_of(lower_third).is_none());
}

#[test]
fn source_of_is_none_for_a_dangling_reference() {
    let preset =
        Preset::parse(r#"<XML><Input Type="22" Key="v" VirtualInputKey="gone" /></XML>"#).unwrap();
    let input = &preset.inputs[0];
    assert!(input.source_reference().is_some());
    assert!(preset.source_of(input).is_none());
}

#[test]
fn source_of_matches_keys_ignoring_ascii_case() {
    let preset = Preset::parse(
        r#"<XML>
             <Input Type="4000" Key="ABCDEF-01" />
             <Input Type="22" Key="v" VirtualInputKey="abcdef-01" />
           </XML>"#,
    )
    .unwrap();
    let source = preset.source_of(&preset.inputs[1]).unwrap();
    assert_eq!(source.key, "ABCDEF-01");
    assert_eq!(
        preset.input("Abcdef-01").map(|i| i.key.as_str()),
        Some("ABCDEF-01")
    );
}

#[test]
fn titles_do_not_affect_references() {
    let preset = Preset::parse(
        r#"<XML>
             <Input Type="4000" Key="source-1" Title="Renamed Twice" OriginalTitle="anything" />
             <Input Type="22" Key="v" Title="Not Feed 1 At All" VirtualInputKey="source-1" />
           </XML>"#,
    )
    .unwrap();
    let virtual_input = preset.input("v").unwrap();
    assert_eq!(virtual_input.title.as_deref(), Some("Not Feed 1 At All"));
    assert_eq!(
        preset.source_of(virtual_input).map(|i| i.key.as_str()),
        Some("source-1")
    );
}

#[test]
fn blank_identifiers_read_as_none() {
    let preset = Preset::parse(
        r#"<XML><Input Type=" 22 " Key=" v " VirtualInputKey="" ShaderSource=" s " PTZProvider=" " PTZConnection=" 192.0.2.1 " NDISourceName="" /></XML>"#,
    )
    .unwrap();
    let input = &preset.inputs[0];
    assert_eq!(input.key, "v");
    assert_eq!(input.kind, Some(InputKind::Virtual));
    assert_eq!(input.ptz_provider, None);
    assert_eq!(input.ptz_connection.as_deref(), Some("192.0.2.1"));
    assert_eq!(input.ndi_source_name, None);
    assert_eq!(input.virtual_input_key, None);
    let reference = input.source_reference().unwrap();
    assert_eq!(reference.key, "s");
    assert_eq!(reference.field, ReferenceField::ShaderSource);
}

#[test]
fn a_virtual_input_without_references_has_no_source() {
    let preset = Preset::parse(r#"<XML><Input Type="22" Key="v" Title="Alone" /></XML>"#).unwrap();
    let input = &preset.inputs[0];
    assert_eq!(input.kind, Some(InputKind::Virtual));
    assert_eq!(input.source_reference(), None);
    assert!(preset.source_of(input).is_none());
}

#[test]
fn strict_parsing_refuses_a_repeated_key_naming_it_as_first_spelled() {
    let document = r#"<XML>
             <Input Type="4000" Key="b" PTZConnection="192.0.2.1" />
             <Input Type="4000" Key="a" PTZConnection="192.0.2.2" />
             <Input Type="4000" Key="unique" />
             <Input Type="4000" Key="A" />
             <Input Type="4000" Key=" B " PTZConnection="192.0.2.3" />
           </XML>"#;
    let preset = Preset::parse(document).unwrap();
    assert_eq!(
        preset.input("B").unwrap().ptz_connection.as_deref(),
        Some("192.0.2.1")
    );
    let refused = Preset::parse_strict(document).unwrap_err();
    assert_eq!(
        refused,
        PresetError::Structure(StructureError::DuplicateInputKey("a".into()))
    );
    assert_eq!(refused.to_string(), r#"duplicate input key "a""#);
}

#[test]
fn strict_parsing_matches_a_guid_in_any_form_and_skips_inputs_without_a_key() {
    let guid = "4d08c3c4-dfd4-49db-9cf0-6712760c87f8";
    let distinct = r#"<XML><Input Key="k1"/><Input/><Input Key=" "/><Input/></XML>"#;
    assert_eq!(
        Preset::parse_strict(distinct),
        Ok(Preset::parse(distinct).unwrap())
    );
    for other in [
        "{4D08C3C4-DFD4-49DB-9CF0-6712760C87F8}",
        "4D08C3C4DFD449DB9CF06712760C87F8",
        "(4d08c3c4-dfd4-49db-9cf0-6712760c87f8)",
    ] {
        assert_eq!(
            Preset::parse_strict(&format!(
                r#"<XML><Input Key="{guid}"/><Input Key="{other}"/></XML>"#
            )),
            Err(PresetError::Structure(StructureError::DuplicateInputKey(
                guid.into()
            ))),
            "{other}"
        );
    }
}

#[test]
fn strict_parsing_refuses_a_repeated_version() {
    for document in [
        "<XML><Version>9</Version><Version>10</Version></XML>",
        r#"<XML><Version>9</Version><Input Key="k"/><Version>9</Version></XML>"#,
    ] {
        assert_eq!(
            Preset::parse_strict(document),
            Err(PresetError::Structure(StructureError::DuplicateElement(
                "Version".into()
            ))),
            "{document}"
        );
        assert!(Preset::parse(document).is_ok());
    }
    assert_eq!(
        Preset::parse_strict("<XML><Version>9</Version></XML>")
            .unwrap()
            .version
            .as_deref(),
        Some("9")
    );
    assert_eq!(
        Preset::parse_strict("<Preset/>"),
        Err(PresetError::Xml(crate::XmlError::WrongRoot {
            found: "Preset".into(),
            expected: "XML"
        }))
    );
}

#[test]
fn an_input_without_a_key_is_kept_but_never_looked_up() {
    let preset =
        Preset::parse(r#"<XML><Input Type="2" Title="No Key" /><Input Key="" /></XML>"#).unwrap();
    assert_eq!(preset.inputs.len(), 2);
    assert_eq!(preset.inputs[0].key, "");
    assert_eq!(preset.inputs[0].title.as_deref(), Some("No Key"));
    assert_eq!(preset.inputs[1].kind, None);
    assert!(preset.input("").is_none());
}

#[test]
fn entities_in_titles_are_decoded() {
    let preset = Preset::parse(
        r#"<XML><Input Type="2" Key="k" Title="Q&amp;A &lt;Live&gt; &quot;Now&quot;" OriginalTitle="Caf&#233;" /></XML>"#,
    )
    .unwrap();
    let input = &preset.inputs[0];
    assert_eq!(input.title.as_deref(), Some(r#"Q&A <Live> "Now""#));
    assert_eq!(input.original_title.as_deref(), Some("Café"));
}

#[test]
fn a_preset_without_inputs_is_empty() {
    let preset = Preset::parse("<XML><Version>9</Version></XML>").unwrap();
    assert!(preset.inputs.is_empty());
    assert_eq!(preset.version.as_deref(), Some("9"));

    let bare = Preset::parse("<?xml version=\"1.0\"?>\n<XML/>").unwrap();
    assert!(bare.inputs.is_empty());
    assert_eq!(bare.version, None);
}

#[test]
fn a_root_other_than_xml_is_rejected() {
    let error = Preset::parse(r#"<vmix><Input Type="22" Key="v" /></vmix>"#).unwrap_err();
    assert!(error.to_string().contains("<vmix>"), "{error}");
}

#[test]
fn malformed_xml_is_rejected() {
    let error = Preset::parse("<XML><Input Key=").unwrap_err();
    assert!(error.to_string().contains("malformed"), "{error}");

    let error = Preset::parse("<XML><Input Key=\"k\"></XML>").unwrap_err();
    assert!(error.to_string().contains("malformed"), "{error}");
}

#[test]
fn empty_text_is_rejected() {
    let error = Preset::parse("   ").unwrap_err();
    assert_eq!(error.to_string(), "no root element");
}

#[test]
fn titles_are_kept_as_written_and_an_empty_one_is_none() {
    let preset = Preset::parse(
        r#"<XML><Input Key="a" Title=" Feed 1 " OriginalTitle="  " /><Input Key="b" Title="" /></XML>"#,
    )
    .unwrap();
    assert_eq!(preset.inputs[0].title.as_deref(), Some(" Feed 1 "));
    assert_eq!(preset.inputs[0].original_title.as_deref(), Some("  "));
    assert_eq!(preset.inputs[1].title, None);
    assert_eq!(preset.inputs[1].original_title, None);
}

#[test]
fn any_well_formed_version_parses() {
    let version = |xml: &str| Preset::parse(xml).unwrap().version;
    assert_eq!(
        version("<XML><Version>9</Version><Version>10</Version></XML>").as_deref(),
        Some("9")
    );
    assert_eq!(
        version("<XML><Version>9</Version><Input Key=\"k\"/><Version>10</Version></XML>")
            .as_deref(),
        Some("9")
    );
    assert_eq!(version("<XML><Version><b>9</b></Version></XML>"), None);
    assert_eq!(
        version("<XML><Version a=\"x\"> 9<b>1</b> </Version></XML>").as_deref(),
        Some("9")
    );
    assert_eq!(version("<XML><Version>  </Version></XML>"), None);
}

#[test]
fn parses_through_from_str() {
    let preset: Preset = SAMPLE.parse().unwrap();
    assert_eq!(preset, sample());
    assert_eq!(
        "<vmix/>".parse::<Preset>().unwrap_err(),
        Preset::parse("<vmix/>").unwrap_err()
    );
}

#[cfg(feature = "serde")]
#[test]
fn serde_field_names_are_camel_case() {
    let preset = sample();
    let json = serde_json::to_value(&preset).unwrap();
    let mut keys: Vec<&String> = json["inputs"][0].as_object().unwrap().keys().collect();
    keys.sort();
    assert_eq!(
        keys,
        [
            "key",
            "kind",
            "ndiSourceName",
            "originalTitle",
            "ptzConnection",
            "ptzProvider",
            "shaderSource",
            "title",
            "virtualInputKey"
        ]
    );
    assert_eq!(json["version"], "9");
    assert_eq!(serde_json::from_value::<Preset>(json).unwrap(), preset);
}

#[test]
fn preset_errors_expose_the_xml_failure() {
    use crate::XmlError;

    assert!(matches!(
        Preset::parse("<XML>"),
        Err(PresetError::Xml(XmlError::Malformed(_)))
    ));
    assert_eq!(Preset::parse(""), Err(PresetError::Xml(XmlError::NoRoot)));
    assert_eq!(
        Preset::parse("<vmix />"),
        Err(PresetError::Xml(XmlError::WrongRoot {
            found: "vmix".into(),
            expected: "XML"
        }))
    );
}
