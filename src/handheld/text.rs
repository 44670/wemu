// SPDX-License-Identifier: Apache-2.0
//! Big5 GDI text uses the SDK's own bitmap glyphs. Leave Win32 metrics,
//! alignment, device clipping and dirty rectangles to the shared renderer.

use encoding_rs::{DecoderResult, BIG5};
use three_dos::pixel_font;

fn decode(pair: [u8; 2]) -> Option<char> {
    let mut decoder = BIG5.new_decoder_without_bom_handling();
    let mut output = [0; 8];
    let (result, used, written) =
        decoder.decode_to_utf8_without_replacement(&pair, &mut output, true);
    if result != DecoderResult::InputEmpty || used != 2 {
        return None;
    }
    core::str::from_utf8(&output[..written])
        .ok()?
        .chars()
        .next()
}

pub fn draw_pair(pair: [u8; 2], width: i32, height: i32, mut pixel: impl FnMut(i32, i32)) {
    let Some(glyph) = decode(pair)
        .and_then(pixel_font::glyph)
        .or_else(|| pixel_font::glyph(char::REPLACEMENT_CHARACTER))
    else {
        return;
    };
    // Sample the center of each destination pixel. Keep the guest's cell
    // advance even for punctuation and for fonts smaller than 12 pixels.
    for y in 0..height {
        let row = glyph.rows[((2 * y + 1) * 6 / height) as usize];
        if row != 0 {
            for x in 0..width {
                if row & (0x800 >> ((2 * x + 1) * 6 / width)) != 0 {
                    pixel(x, y);
                }
            }
        }
    }
}
