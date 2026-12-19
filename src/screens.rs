// SPDX-License-Identifier: MIT
//! Local screens drawn without the layout engine: identification, diagnostics, maintenance access with QR codes, an
//! invalid-image notice and a colour and orientation test pattern. Text uses the renderer's JetBrains Mono strikes,
//! single lines only. Only the strikes named here are linked.

use crate::{Error, Result, panel};
use hopaganda_render::{
    Frame, bitmap,
    glyphs::{Font, strikes},
};
use qrcodegen::{QrCode, QrCodeEcc};

const WHITE: u8 = 0;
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

/// The largest font whose line fits `width`, else the smallest, which clips.
fn fit<'a>(fonts: &'a [Font], text: &str, width: i32) -> &'a Font {
    let smallest = fonts.len() - 1;
    fonts
        .iter()
        .find(|font| font.width(text) <= width)
        .unwrap_or(&fonts[smallest])
}

/// A title, a red rule and lines of text. The body uses the largest size at which every line fits the height and the
/// width, else the smallest, where lines that are too wide clip. Lines below the last row are dropped.
pub fn text_screen(title: &str, lines: &[String]) -> Result<Frame> {
    let mut canvas = Canvas::new();
    heading_and_lines(&mut canvas, title, lines, USABLE)?;
    canvas.into_frame()
}

/// Draws [`text_screen`]'s title and rule across the panel and its lines within `width`. Returns the body's top.
fn heading_and_lines(canvas: &mut Canvas, title: &str, lines: &[String], width: i32) -> Result<i32> {
    let (titles, body) = (fonts(&TITLE)?, fonts(&BODY)?);
    let heading = fit(&titles, title, USABLE);
    canvas.text(heading, MARGIN, MARGIN - 8, title, BLACK);
    let rule = MARGIN - 8 + heading.line_height() + 4;
    canvas.fill(MARGIN, rule, USABLE, 6, RED);
    let top = rule + 26;
    // Rows stay above the status line's strip, which service screens carry.
    let bottom = i32::from(panel::HEIGHT) - STATUS_HEIGHT - 2;
    let rows = i32::try_from(lines.len()).unwrap_or(i32::MAX);
    // One size for every line, so neighbouring lines never differ.
    let font = body
        .iter()
        .find(|font| {
            rows.saturating_mul(font.line_height()) <= bottom - top
                && lines.iter().all(|line| font.width(line) <= width)
        })
        .unwrap_or(&body[body.len() - 1]);
    let row_height = font.line_height();
    let mut y = top;
    for line in lines {
        if y + row_height > bottom {
            break;
        }
        canvas.text(font, MARGIN, y, line, BLACK);
        y += row_height;
    }
    Ok(top)
}

/// A QR code to scan, with a short caption below it.
pub struct Code<'a> {
    pub caption: &'a str,
    pub text: &'a str,
}

/// Width of the QR column on [`access_screen`]: two codes of 41 modules (a Wi-Fi login) at 4 px side by side.
const CODES: i32 = 2 * 164 + 24;
/// Space between a code's quiet zone and its caption, and between the text and the codes.
const GAP: i32 = 24;
/// Quiet zone width in modules on every side.
const QUIET_ZONE: i32 = 4;

/// [`text_screen`] with up to two QR codes to the right of the lines, each the largest whole-pixel size that fits
/// half the column, captions centred below. Codes that cannot be encoded are left out.
pub fn access_screen(title: &str, lines: &[String], codes: &[Code<'_>]) -> Result<Frame> {
    let codes: Vec<(&str, QrCode)> = codes
        .iter()
        .take(2)
        .filter_map(|c| Some((c.caption, QrCode::encode_text(c.text, QrCodeEcc::Medium).ok()?)))
        .collect();
    if codes.is_empty() {
        return text_screen(title, lines);
    }
    let mut canvas = Canvas::new();
    let top = heading_and_lines(&mut canvas, title, lines, USABLE - CODES - GAP)?;
    let caption = Font::parse(BODY[1]).ok_or(Error::Integrity)?;
    let budget = (CODES - GAP) / 2;
    let module = |code: &QrCode| (budget / (code.size() + 2 * QUIET_ZONE)).max(1);
    // Captions share one line below the tallest code.
    let tallest = codes
        .iter()
        .map(|(_, code)| (code.size() + 2 * QUIET_ZONE) * module(code))
        .max()
        .unwrap_or(0);
    let mut x = MARGIN + USABLE - CODES;
    for (text, code) in &codes {
        let module = module(code);
        let side = (code.size() + 2 * QUIET_ZONE) * module;
        // Centre each code in its half, white quiet zone included.
        let left = x + (budget - side) / 2;
        canvas.fill(left, top, side, side, WHITE);
        for my in 0..code.size() {
            for mx in 0..code.size() {
                if code.get_module(mx, my) {
                    let (px, py) = (left + (mx + QUIET_ZONE) * module, top + (my + QUIET_ZONE) * module);
                    canvas.fill(px, py, module, module, BLACK);
                }
            }
        }
        canvas.text(
            &caption,
            x + (budget - caption.width(text)) / 2,
            top + tallest + 4,
            text,
            BLACK,
        );
        x += budget + GAP;
    }
    canvas.into_frame()
}

/// The status line's font scale, 2-pixel strokes in solid black, the white margin around it and the strip's height.
const STATUS_SCALE: i32 = 2;
const STATUS_PAD: i32 = 4;
const STATUS_HEIGHT: i32 = bitmap::HEIGHT * STATUS_SCALE + 2 * STATUS_PAD;

/// `frame` with `text` on a white strip in its bottom-left corner, in the 5 × 7 font at double size. The stored frame
/// is untouched: this goes only to the panel.
pub fn status_overlay(frame: &Frame, text: &str) -> Result<Frame> {
    if (frame.format(), frame.width(), frame.height()) != (panel::FORMAT, panel::WIDTH, panel::HEIGHT) {
        return Err(Error::Integrity);
    }
    let mut canvas = Canvas {
        data: frame.as_bytes().to_vec(),
    };
    let width = bitmap::width(text, STATUS_SCALE) + 2 * STATUS_PAD;
    let top = i32::from(panel::HEIGHT) - STATUS_HEIGHT;
    canvas.fill(0, top, width, STATUS_HEIGHT, WHITE);
    bitmap::draw(text, STATUS_PAD, top + STATUS_PAD, STATUS_SCALE, |x, y| {
        canvas.set(x, y, BLACK)
    });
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

    #[test]
    fn the_status_line_changes_only_its_corner() {
        let content = test_pattern().unwrap();
        let text = "43% 0a1b2c3d4e5f #65 2026-12-19 14:05";
        let shown = status_overlay(&content, text).unwrap();
        // 37 characters at 12 px less the 2 px gap after the last, plus 4 px margins: 450 × 22 px at the bottom-left.
        let (right, top) = (bitmap::width(text, STATUS_SCALE) + 2 * STATUS_PAD, 480 - 22);
        assert_eq!(right, 450);
        let mut ink = 0;
        for y in 0..panel::HEIGHT {
            for x in 0..panel::WIDTH {
                let inside = i32::from(x) < right && i32::from(y) >= top;
                let pixel = shown.get(x, y);
                if inside {
                    assert!(matches!(pixel, Some(WHITE | BLACK)), "{x},{y}");
                    ink += usize::from(pixel == Some(BLACK));
                } else {
                    assert_eq!(pixel, content.get(x, y), "{x},{y}");
                }
            }
        }
        assert!(ink > 500);
    }

    #[test]
    fn text_rows_stay_clear_of_the_status_line() {
        // More lines than fit at any size: the smallest font fills down to the strip and drops the rest.
        let lines: Vec<String> = (0..30).map(|i| format!("Line {i} WWWWWWWWWW")).collect();
        let frame = text_screen("DIAGNOSTICS", &lines).unwrap();
        let top = 480 - STATUS_HEIGHT as u16;
        assert_eq!(STATUS_HEIGHT, 22);
        let ink = (0..panel::WIDTH).any(|x| (top..panel::HEIGHT).any(|y| frame.get(x, y) != Some(WHITE)));
        assert!(!ink);
        let above = (0..panel::WIDTH).any(|x| (top - 80..top).any(|y| frame.get(x, y) == Some(BLACK)));
        assert!(above, "the last row should reach close to the strip");
    }

    /// Decode every QR code on a frame with an independent decoder, left to right.
    fn scan(frame: &Frame) -> Vec<String> {
        let (w, h) = (usize::from(panel::WIDTH), usize::from(panel::HEIGHT));
        let mut image = rqrr::PreparedImage::prepare_from_greyscale(w, h, |x, y| {
            if frame.get(x as u16, y as u16) == Some(WHITE) {
                255
            } else {
                0
            }
        });
        let mut grids = image.detect_grids();
        grids.sort_by_key(|g| g.bounds[0].x);
        grids
            .iter()
            .filter_map(|g| g.decode().ok().map(|(_, text)| text))
            .collect()
    }

    #[test]
    fn the_setup_screen_scans_to_the_network_and_the_page() {
        // A fictional network name and the longest password, with characters the Wi-Fi payload escapes.
        let join = hopaganda_render::qr::wifi_payload("Hopaganda-D-a1b2c3", "x;y:z\\12");
        let lines = [
            "Wi-Fi Hopaganda-D-a1b2c3",
            "Password x;y:z\\12",
            "Open http://10.42.42.1/",
            "Press GREEN to check in",
            "Press LEFT to leave",
        ]
        .map(String::from);
        let codes = [
            Code {
                caption: "Join",
                text: &join,
            },
            Code {
                caption: "Open",
                text: "http://10.42.42.1/",
            },
        ];
        let frame = access_screen("MAINTENANCE", &lines, &codes).unwrap();
        assert_eq!(scan(&frame), [join.as_str(), "http://10.42.42.1/"]);
        // The longest line keeps the largest body size clear of the codes.
        let body = Font::parse(BODY[1]).unwrap();
        assert!(MARGIN + body.width(&lines[0]) <= MARGIN + USABLE - CODES - GAP);
    }

    #[test]
    fn the_station_screen_scans_to_the_page() {
        let lines = ["Network Example".into(), "Open http://192.0.2.10/".into()];
        let code = [Code {
            caption: "Open",
            text: "http://192.0.2.10/",
        }];
        let frame = access_screen("MAINTENANCE", &lines, &code).unwrap();
        assert_eq!(scan(&frame), ["http://192.0.2.10/"]);
    }
}
