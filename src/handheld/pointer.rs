// SPDX-License-Identifier: Apache-2.0
//! Guest coordinates and the LCD overlay share the same fit and zoom geometry.

pub fn fit(cols: usize, width: usize, height: usize) -> (usize, usize) {
    let w = (240 * width * (cols / 400) / height).clamp(1, cols);
    let h = (400 * height / width).clamp(1, 240);
    (w, h)
}

pub fn crop(width: usize, height: usize, (x, y): (u32, u32)) -> (usize, usize, usize, usize) {
    let w = width.min(400);
    let h = height.min(240);
    let left = (x as usize).saturating_sub(w / 2).min(width - w);
    let top = (y as usize).saturating_sub(h / 2).min(height - h);
    (left, top, w, h)
}

pub fn project(
    cols: usize,
    width: usize,
    height: usize,
    pos: (u32, u32),
    zoom: bool,
) -> (usize, usize) {
    let (x, y) = (pos.0 as usize, pos.1 as usize);
    if zoom {
        let (left, top, w, h) = crop(width, height, pos);
        let scale = cols / 400;
        return (
            (cols - w * scale) / 2 + (x - left) * scale,
            (240 - h) / 2 + y - top,
        );
    }
    let (w, h) = fit(cols, width, height);
    // Aim at the center of a guest pixel, including when a small window is enlarged.
    (
        (cols - w) / 2 + (x * w + w / 2) / width,
        (240 - h) / 2 + (y * h + h / 2) / height,
    )
}

/// Paint on the rotated LCD back page. The guest and the saved frame stay clean.
pub fn draw(page: &mut [u16], (x, y): (usize, usize)) {
    const ARROW: &[&[u8]] = &[
        b"#",
        b"##",
        b"#o#",
        b"#oo#",
        b"#ooo#",
        b"#oooo#",
        b"#ooooo#",
        b"#oooooo#",
        b"#ooooooo#",
        b"#oooo#####",
        b"#oo#oo#",
        b"#o##oo#",
        b"##  #oo#",
        b"#   #oo#",
        b"     ##",
    ];
    let cols = page.len() / 240;
    // Two adjacent columns form one square pixel in wide mode.
    let scale = cols / 400;
    for (dy, row) in ARROW.iter().enumerate().take(240 - y) {
        for (dx, &dot) in row.iter().enumerate() {
            let color = match dot {
                b'#' => 0,
                b'o' => 0xffff,
                _ => continue,
            };
            let start = x + dx * scale;
            for col in start..(start + scale).min(cols) {
                page[col * 240 + 239 - y - dy] = color;
            }
        }
    }
}
