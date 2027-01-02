//! Native paste key chord via `bar_anchor::paste` (`zwp-virtual-keyboard-v1`).

#[cfg(target_os = "linux")]
#[cfg_attr(not(test), allow(unused_imports))]
pub(crate) use bar_anchor::paste::KEYMAP;

#[cfg(target_os = "linux")]
pub fn has_virtual_keyboard() -> Result<bool, String> {
    bar_anchor::paste::has_virtual_keyboard()
}

#[cfg(target_os = "linux")]
pub fn paste_chord(terminal: bool) -> Result<(), String> {
    bar_anchor::paste::paste_chord(terminal).map_err(|e| e.to_string())
}

#[cfg(not(target_os = "linux"))]
#[allow(dead_code)]
pub(crate) const KEYMAP: &[u8] = b"";

#[cfg(not(target_os = "linux"))]
pub fn has_virtual_keyboard() -> Result<bool, String> {
    Ok(false)
}

#[cfg(not(target_os = "linux"))]
pub fn paste_chord(_terminal: bool) -> Result<(), String> {
    Err("native virtual keyboard paste is only supported on Linux".into())
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::KEYMAP;

    #[test]
    fn keymap_is_nul_terminated_and_defines_paste_keys() {
        assert_eq!(KEYMAP.last().copied(), Some(0));
        let text = std::str::from_utf8(&KEYMAP[..KEYMAP.len() - 1]).unwrap();
        assert!(text.contains("<LCTL> = 37;"));
        assert!(text.contains("<LFSH> = 50;"));
        assert!(text.contains("<AB04> = 55;"));
        assert!(text.contains("[ Control_L ]"));
        assert!(text.contains("[ Shift_L ]"));
        assert!(text.contains("[ v, V ]"));
        assert!(text.contains("modifier_map Control { <LCTL> };"));
        assert!(text.contains("modifier_map Shift { <LFSH> };"));
    }
}
