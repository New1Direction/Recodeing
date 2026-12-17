use super::build_live_args_with_flags;
use std::ffi::OsString;

fn args(base: &[OsString], unplugged: bool) -> Vec<OsString> {
    build_live_args_with_flags(
        base,
        Some("anthropic"),
        Some("m"),
        "fast",
        None,
        Some("ask"),
        false,
        false,
        unplugged,
    )
}

#[test]
fn the_unplugged_switch_starts_the_chat_with_the_flag() {
    assert!(args(&[], true).iter().any(|a| a == "--unplugged"));
    assert!(!args(&[], false).iter().any(|a| a == "--unplugged"));
}

#[test]
fn turning_the_switch_off_drops_a_flag_from_the_launch_arguments() {
    let base: Vec<OsString> = vec!["--unplugged".into(), "--gate".into(), "ask".into()];
    assert!(!args(&base, false).iter().any(|a| a == "--unplugged"));
    assert_eq!(
        args(&base, true)
            .iter()
            .filter(|a| *a == "--unplugged")
            .count(),
        1
    );
}
