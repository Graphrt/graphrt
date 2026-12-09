//! The characters a terminal acts on (`graphrt_util::terminal_text`) are the ones the manifest text rules of the
//! plugin scan call invisible.
#![cfg(feature = "plugin-check")]

#[test]
fn the_set_is_the_one_of_the_manifest_text_rules_of_the_scan() {
    for code in 0..=0x10_ffff_u32 {
        if let Some(ch) = char::from_u32(code) {
            assert_eq!(
                graphrt_util::terminal_text::unsafe_char(ch),
                graphrt_plugin_scan::is_invisible_text_char(ch),
                "U+{code:04X}"
            );
        }
    }
}
