//! Map common PC/AT set-1 codes to evdev without translating text or IMEs.
//! Extended keys must retain their E0 prefix (e.g. Right Ctrl vs Left Ctrl).
const EXTENDED: &[(u16, u16)] = &[
    (0x1c, 96),
    (0x1d, 97),
    (0x35, 98),
    (0x37, 99),
    (0x38, 100),
    (0x47, 102),
    (0x48, 103),
    (0x49, 104),
    (0x4b, 105),
    (0x4d, 106),
    (0x4f, 107),
    (0x50, 108),
    (0x51, 109),
    (0x52, 110),
    (0x53, 111),
    (0x20, 113),
    (0x2e, 114),
    (0x30, 115),
    (0x5b, 125),
    (0x5c, 126),
    (0x5d, 127),
    (0x19, 163),
    (0x22, 164),
    (0x10, 165),
    (0x24, 166),
];
#[cfg(any(windows, test))]
pub fn to_linux(code: u16, extended: bool) -> Option<u16> {
    if extended {
        EXTENDED.iter().find(|(s, _)| *s == code).map(|(_, k)| *k)
    } else {
        matches!(code,1..=83|86..=88).then_some(code)
    }
}
// Do not forward power, sleep, reserved emergency or vendor-defined keys.
pub fn supported(key: u16) -> bool {
    !matches!(key, 87 | 88) && to_windows(key).is_some()
}
pub fn to_windows(key: u16) -> Option<(u16, bool)> {
    if matches!(key,1..=83|86..=88) {
        Some((key, false))
    } else {
        EXTENDED
            .iter()
            .find(|(_, k)| *k == key)
            .map(|(s, _)| (*s, true))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn extended_codes_do_not_alias_the_keypad() {
        for k in 1..=255 {
            if let Some((scan, ext)) = to_windows(k) {
                assert_eq!(to_linux(scan, ext), Some(k));
            }
        }
        assert_eq!(to_linux(0x1d, true), Some(97));
        assert_eq!(to_linux(0x1d, false), Some(29));
        assert_eq!(to_linux(0x4b, true), Some(105));
        assert_eq!(to_linux(0x4b, false), Some(75));
        assert_eq!(to_linux(0xff, false), None);
    }
}
