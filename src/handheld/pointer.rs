// SPDX-License-Identifier: Apache-2.0
//! Guest coordinates and the LCD overlay share the same fit and zoom geometry.

pub fn scale(cols: usize) -> usize {
    if cols == 800 {
        2
    } else {
        1
    }
}

pub fn fit(cols: usize, width: usize, height: usize) -> (usize, usize) {
    let scale = scale(cols);
    let w = (240 * width * scale / height).clamp(1, cols);
    let h = (cols / scale * height / width).clamp(1, 240);
    (w, h)
}

pub fn crop(
    cols: usize,
    width: usize,
    height: usize,
    (x, y): (u32, u32),
) -> (usize, usize, usize, usize) {
    let w = width.min(cols / scale(cols));
    let h = height.min(240);
    let left = (x as usize).saturating_sub(w / 2).min(width - w);
    let top = (y as usize).saturating_sub(h / 2).min(height - h);
    (left, top, w, h)
}

/// Ignore the margins around a letterboxed client. A zoomed drag uses the
/// crop from pen-down so that holding the pen still cannot pan the image.
pub fn from_touch(
    width: usize,
    height: usize,
    focus: Option<(u32, u32)>,
    x: u16,
    y: u16,
) -> Option<(u32, u32)> {
    let (left, top, w, h) = if let Some(anchor) = focus {
        crop(320, width, height, anchor)
    } else {
        let (w, h) = fit(320, width, height);
        (0, 0, w, h)
    };
    let u = usize::from(x).checked_sub((320 - w) / 2)?;
    let v = usize::from(y).checked_sub((240 - h) / 2)?;
    if u >= w || v >= h {
        return None;
    }
    if focus.is_some() {
        return Some(((left + u) as u32, (top + v) as u32));
    }
    let map = |value: usize, extent: usize, size: usize| {
        if extent == 1 {
            size / 2
        } else {
            (value * (size - 1) + (extent - 1) / 2) / (extent - 1)
        }
    };
    Some((map(u, w, width) as u32, map(v, h, height) as u32))
}

pub fn project(
    cols: usize,
    width: usize,
    height: usize,
    pos: (u32, u32),
    focus: Option<(u32, u32)>,
) -> (usize, usize) {
    let (x, y) = (pos.0 as usize, pos.1 as usize);
    if let Some(anchor) = focus {
        let (left, top, w, h) = crop(cols, width, height, anchor);
        let scale = scale(cols);
        return (
            (cols - w * scale) / 2 + x.saturating_sub(left).min(w - 1) * scale,
            (240 - h) / 2 + y.saturating_sub(top).min(h - 1),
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
    let scale = scale(cols);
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
