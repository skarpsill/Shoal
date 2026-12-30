//! DoP (DSD over PCM) helpers.

/// Packs one DoP 24-bit word (marker + 16 payload bits) into a signed
/// 24-bit integer sign-extended to `i32`. I24 writes it directly; I32 writes
/// it left-justified (`word << 8`).
pub(crate) fn dop_word_i32(marker_fa: bool, payload: [u8; 2]) -> i32 {
    let marker: u32 = if marker_fa { 0xFA } else { 0x05 };
    let payload16 = u16::from_be_bytes(payload) as u32;
    let word = (marker << 16) | payload16;
    if word & 0x0080_0000 != 0 {
        word as i32 - 0x0100_0000
    } else {
        word as i32
    }
}

/// Test helper: the legacy float representation of a DoP word.
#[cfg(test)]
pub(crate) fn dop_word_f32(marker_fa: bool, payload: [u8; 2]) -> f32 {
    dop_word_i32(marker_fa, payload) as f32 / 8_388_608.0
}
