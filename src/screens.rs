// SPDX-License-Identifier: MIT
//! Local screens drawn without the layout engine: identification, diagnostics, maintenance access, an invalid-image
//! notice and a colour and orientation test pattern. Text uses the renderer's JetBrains Mono strikes, single lines
//! only. Only the strikes named here are linked.

use crate::{Error, Result, panel};
use hopaganda_render::{
    Frame,
    glyphs::{Font, strikes},
};

const BLACK: u8 = 1;
const RED: u8 = 2;
const MARGIN: i32 = 32;

/// Title sizes, largest first.
const TITLE: [&[u8]; 2] = [strikes::BOLD_56, strikes::BOLD_40];
/// Body sizes, largest first. Bold and no smaller than 24 px: on the panel, regular and 20 px strokes read as thin and
/// grey even with hinted strikes.
const BODY: [&[u8]; 2] = [strikes::BOLD_32, strikes::BOLD_24];
const LABEL: &[u8] = strikes::BOLD_40;

fn fonts(blobs: &[&'static [u8]]) -> Result<Vec<Font>> {
    blobs
        .iter()
        .map(|blob| Font::parse(blob).ok_or(Error::Integrity))
        .collect()
}

struct Canvas {
    data: Vec<u8>,
}

impl Canvas {
    fn new() -> Self {
        Self {
            data: vec![0; panel::FRAME_BYTES],
        }
    }

    fn set(&mut self, x: i32, y: i32, index: u8) {
        if !(0..i32::from(panel::WIDTH)).contains(&x) || !(0..i32::from(panel::HEIGHT)).contains(&y) {
            return;
        }
        let at = (y as usize) * usize::from(panel::WIDTH) / 2 + x as usize / 2;
        if x % 2 == 0 {
            self.data[at] = (self.data[at] & 0x0f) | (index << 4);
        } else {
            self.data[at] = (self.data[at] & 0xf0) | index;
        }
    }

    fn fill(&mut self, x: i32, y: i32, w: i32, h: i32, index: u8) {
        for py in y..y + h {
            for px in x..x + w {
                self.set(px, py, index);
            }
        }
    }

    /// Draw one line with its top-left corner at `(x, y)`. Pixels past the panel edge are clipped.
    fn text(&mut self, font: &Font, x: i32, y: i32, text: &str, index: u8) {
        font.draw(text, x, y, |px, py| self.set(px, py, index));
    }

    fn into_frame(self) -> Result<Frame> {
        Frame::from_bytes(panel::FORMAT, panel::WIDTH, panel::HEIGHT, self.data).map_err(|_| Error::Integrity)
    }
}

const USABLE: i32 = panel::WIDTH as i32 - 2 * MARGIN;

/// The largest font whose line fits the usable width, else the smallest, which clips.
fn fit<'a>(fonts: &'a [Font], text: &str) -> &'a Font {
    let smallest = fonts.len() - 1;
    fonts
        .iter()
        .find(|font| font.width(text) <= USABLE)
        .unwrap_or(&fonts[smallest])
}

/// A title, a red rule and lines of text. The body uses the largest size at which every line fits the height; lines
/// that are too wide shrink further, never wrap. Lines below the last row are dropped.
pub fn text_screen(title: &str, lines: &[String]) -> Result<Frame> {
    let (titles, body) = (fonts(&TITLE)?, fonts(&BODY)?);
    let mut canvas = Canvas::new();
    let heading = fit(&titles, title);
    canvas.text(heading, MARGIN, MARGIN - 8, title, BLACK);
    let rule = MARGIN - 8 + heading.line_height() + 4;
    canvas.fill(MARGIN, rule, USABLE, 6, RED);
    let top = rule + 26;
    let bottom = i32::from(panel::HEIGHT) - MARGIN / 2;
    let rows = i32::try_from(lines.len()).unwrap_or(i32::MAX);
    let size = body
        .iter()
        .position(|font| rows.saturating_mul(font.line_height()) <= bottom - top)
        .unwrap_or(body.len() - 1);
    let row_height = body[size].line_height();
    let mut y = top;
    for line in lines {
        if y + row_height > bottom {
            break;
        }
        canvas.text(fit(&body[size..], line), MARGIN, y, line, BLACK);
        y += row_height;
    }
    canvas.into_frame()
}

/// Six palette bars, a black border, corner labels and an arrow pointing to the physical top.
pub fn test_pattern() -> Result<Frame> {
    let label = Font::parse(LABEL).ok_or(Error::Integrity)?;
    let mut canvas = Canvas::new();
    let (w, h) = (i32::from(panel::WIDTH), i32::from(panel::HEIGHT));
    canvas.fill(0, 0, w, 4, BLACK);
    canvas.fill(0, h - 4, w, 4, BLACK);
    canvas.fill(0, 0, 4, h, BLACK);
    canvas.fill(w - 4, 0, 4, h, BLACK);
    let bar = (w - 2 * MARGIN) / 6;
    for index in 0..6u8 {
        let x = MARGIN + i32::from(index) * bar;
        canvas.fill(x, h / 3, bar, h / 3, index);
        let digit = index.to_string();
        canvas.text(
            &label,
            x + (bar - label.width(&digit)) / 2,
            2 * h / 3 + 8,
            &digit,
            BLACK,
        );
    }
    canvas.fill(MARGIN, h / 3 - 2, bar * 6, 2, BLACK);
    canvas.fill(MARGIN, 2 * h / 3, bar * 6, 2, BLACK);
    for (text, x, y) in [
        ("TL", 20, 20),
        ("TR", w - 20 - label.width("TR"), 20),
        ("BL", 20, h - 20 - label.line_height()),
        ("BR", w - 20 - label.width("BR"), h - 20 - label.line_height()),
    ] {
        canvas.text(&label, x, y, text, BLACK);
    }
    // Arrow at the top centre.
    for row in 0..30 {
        canvas.fill(w / 2 - row, 30 + row, 2 * row + 1, 1, RED);
    }
    canvas.fill(w / 2 - 8, 60, 16, 50, RED);
    canvas.text(&label, w / 2 - label.width("UP") / 2, 112, "UP", BLACK);
    canvas.into_frame()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screens_are_valid_frames() {
        let frame = text_screen("HOPAGANDA", &["Display 001122334455".into(), "x".repeat(200)]).unwrap();
        assert_eq!(frame.as_bytes().len(), panel::FRAME_BYTES);
        assert!(frame.as_bytes().iter().any(|&b| b != 0));
        let pattern = test_pattern().unwrap();
        let used: std::collections::BTreeSet<u8> = (0..panel::HEIGHT)
            .flat_map(|y| (0..panel::WIDTH).map(move |x| (x, y)))
            .filter_map(|(x, y)| pattern.get(x, y))
            .collect();
        assert_eq!(used, (0..6).collect());
    }

    #[test]
    fn the_top_left_label_is_top_left() {
        let pattern = test_pattern().unwrap();
        let ink = |x0: u16, y0: u16| (y0..y0 + 40).any(|y| (x0..x0 + 60).any(|x| pattern.get(x, y) == Some(BLACK)));
        assert!(ink(20, 20));
    }
}
