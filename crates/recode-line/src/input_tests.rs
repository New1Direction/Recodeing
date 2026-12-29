use super::*;

#[test]
fn unique_json_parser_rejects_duplicates_at_any_depth() {
    use recode_core::Coded;

    assert_eq!(
        parse_unique_json(r#"{"a":[{"b":1}]}"#).unwrap(),
        serde_json::json!({"a":[{"b":1}]})
    );
    assert!(parse_unique_json(r#"{"a":[{"b":1,"b":2}]}"#).is_err());
    assert_eq!(
        parse_unique_json(r#"{"a":1,"a":2}"#).unwrap_err().code(),
        "bad_json"
    );
    assert!(parse_unique_json(r#"{"a":1} {}"#).is_err());
}

#[test]
fn base64_shape_check() {
    for good in ["TWFu", "TWE=", "TQ==", "ab+/AB09"] {
        assert!(is_standard_base64(good), "{good}");
    }
    for bad in [
        "", "TWF", "TQ=", "====", "T===", "TW\nu", "TW-u", "TW_u", "TW u", "=TWF",
    ] {
        assert!(!is_standard_base64(bad), "{bad:?}");
    }
}

#[test]
fn media_type_check() {
    assert!(is_media_type("image/png", Some("image")));
    assert!(is_media_type("IMAGE/svg+xml", Some("image")));
    assert!(is_media_type("application/pdf", None));
    assert!(!is_media_type("application/pdf", Some("image")));
    for bad in ["", "image", "image/", "/png", "image/p ng", "a/b/c"] {
        assert!(!is_media_type(bad, None), "{bad:?}");
    }
}

#[test]
fn the_decoder_counts_blank_lines() {
    let mut decoder = Decoder::new(DecoderOptions::default());
    assert_eq!(decoder.decode(""), Ok(None));
    assert_eq!(decoder.decode("   \r"), Ok(None));
    assert_eq!(
        decoder.decode(r#"{"type":"cut"}"#),
        Ok(Some(AgentCommand::Cut))
    );
    assert_eq!(
        decoder.decode(r#"{"type":"pause"}"#),
        Ok(Some(AgentCommand::Pause))
    );
    assert_eq!(
        decoder.decode(r#"{"type":"resume"}"#),
        Ok(Some(AgentCommand::Resume))
    );
    let error = decoder.decode("nope").unwrap_err();
    assert_eq!(error.line(), Some(6));
    assert_eq!(decoder.skip_line(), 7);
    assert_eq!(decoder.line_number(), 7);
}
