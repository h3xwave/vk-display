// Protocol observations: https://github.com/syntensa/libre-panel/issues/75
// Public device facts summarized here; no upstream software source reused.
pub(crate) type Report = [u8; 8];
const fn c(a: u8, b: u8, c: u8, d: u8) -> Report {
    [a, b, c, d, 0, 0, 0, 0]
}
pub(crate) const POWER: [Report; 9] = [
    c(0xa6, 3, 3, 0),
    c(0xb5, 0xc5, 0x58, 0),
    c(0xb6, 0xde, 0xee, 1),
    c(0xa6, 7, 1, 2),
    c(0xb5, 0xc4, 0x54, 0),
    c(0xa6, 5, 0, 0),
    c(0xb5, 0xc5, 0x55, 0),
    c(0xb5, 0xf0, 4, 0),
    c(0xb6, 0xf0, 4, 0x6d),
];
pub(crate) const FLASH: [Report; 4] = [
    c(0xf5, 0, 0x1f, 0xe0),
    c(0xf5, 0, 0x1f, 0xe8),
    c(0xf5, 0, 0x1f, 0xf0),
    c(0xf5, 0, 0x1f, 0xf8),
];
pub(crate) const KEEP: Report = c(0xb5, 0, 0x32, 0);
pub(crate) const SETUP: [Report; 9] = [
    c(0xb5, 0xc4, 0x24, 0),
    c(0xb5, 0xc6, 0x50, 0),
    c(0xb5, 0xc3, 0xf, 0),
    c(0xb5, 0xff, 0, 0),
    c(0xb5, 0xf0, 0, 0),
    c(0xb5, 0, 0x31, 0),
    c(0xb5, 0, 0x30, 0),
    KEEP,
    KEEP,
];
pub(crate) fn ramp() -> impl Iterator<Item = Report> {
    (0..RAMP_SET_COUNT as u8).map(|v| c(0xb5, 0xc0, v * 4, 0))
}
pub(crate) const TIMING: [Report; 18] = [
    c(0xa6, 5, 0, 0),
    c(0xb5, 0xc5, 0x55, 0),
    c(0xb5, 0xf5, 7, 0),
    c(0xb6, 0xf5, 7, 2),
    c(0xa6, 4, 0, 0),
    c(0xb5, 0xc5, 0x55, 0),
    KEEP,
    c(0xa6, 3, 3, 0),
    c(0xb5, 0xc5, 0x58, 0),
    [0xa6, 1, 1, 0x68, 3, 0xc0, 0x22, 0],
    c(0xb5, 0xc5, 0x55, 0),
    [0xa6, 2, 0xa0, 0, 1, 0x68, 3, 0xc0],
    c(0xb5, 0xc5, 0x57, 0),
    c(0xa6, 4, 1, 0),
    c(0xb5, 0xc5, 0x55, 0),
    c(0xb6, 0xf2, 0x4e, 0),
    KEEP,
    c(0xb5, 0xf2, 0x42, 0),
];
/// Counts the reported cold block, excluding the four additional preflight identity SETs
/// and commands after the first frame. GET replies are never counted as SETs.
pub(crate) const RAMP_SET_COUNT: usize = 32;
pub(crate) const COLD_SET_COUNT: usize =
    POWER.len() + FLASH.len() * 2 + SETUP.len() + RAMP_SET_COUNT + 1 + TIMING.len();
const _: () = assert!(COLD_SET_COUNT == 77);
pub(crate) const SCAN: [Report; 4] = [
    c(0xb5, 0xf5, 7, 0),
    c(0xb6, 0xf5, 7, 0),
    c(0xa6, 5, 1, 0),
    c(0xb5, 0xc5, 0x55, 0),
];
