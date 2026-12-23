//! Draws a sheet into a bitmap. The same function makes the on-screen preview
//! (low dpi) and the printed page (300 dpi), so what she sees is what she gets.

use std::sync::Arc;

use image::imageops::{self, FilterType};
use image::{Rgba, RgbaImage};

use crate::layout::{Rect, Sheet};

const PAPER: Rgba<u8> = Rgba([255, 255, 255, 255]);
const HINT: Rgba<u8> = Rgba([210, 216, 222, 255]);

pub struct Options {
    pub dpi: f32,
    pub filter: FilterType,
    /// Draw dashed outlines for empty spots (screen only, never on paper).
    pub hints: bool,
}

pub const PREVIEW: Options = Options { dpi: 100.0, filter: FilterType::Triangle, hints: true };
/// The check screen: exactly the paper, nothing added.
pub const CHECK: Options = Options { hints: false, ..PREVIEW };
pub const PRINT: Options = Options { dpi: 300.0, filter: FilterType::CatmullRom, hints: false };

/// What the sheet looks like in black and white. Used on screen and for printing.
pub fn to_grey(img: &mut RgbaImage) {
    use image::Pixel;
    for p in img.pixels_mut() {
        let l = p.to_luma().0[0];
        *p = Rgba([l, l, l, p.0[3]]);
    }
}

fn px(mm: f32, dpi: f32) -> i64 {
    (mm / 25.4 * dpi).round() as i64
}

/// `source(photo)` returns any resolution of that photo; crops are relative, so a
/// small preview copy and the full-size file produce the same picture.
/// Stops at the first photo `source` cannot deliver: no sheet with a hole in it.
pub fn render_sheet<E>(
    sheet: &Sheet,
    opts: &Options,
    source: &mut dyn FnMut(usize) -> Result<Arc<RgbaImage>, E>,
) -> Result<RgbaImage, E> {
    let dpi = opts.dpi;
    let mut canvas = RgbaImage::from_pixel(
        px(sheet.size.w, dpi).max(1) as u32,
        px(sheet.size.h, dpi).max(1) as u32,
        PAPER,
    );

    for slot in &sheet.slots {
        let src = source(slot.photo)?;
        let p = slot.placement;
        let (sw, sh) = (src.width() as f32, src.height() as f32);
        let cx = (p.crop.x * sw).round().clamp(0.0, sw - 1.0) as u32;
        let cy = (p.crop.y * sh).round().clamp(0.0, sh - 1.0) as u32;
        let cw = ((p.crop.w * sw).round() as u32).clamp(1, src.width() - cx);
        let ch = ((p.crop.h * sh).round() as u32).clamp(1, src.height() - cy);
        let cropped = imageops::crop_imm(src.as_ref(), cx, cy, cw, ch).to_image();

        let (x0, y0) = (px(p.dest.x, dpi), px(p.dest.y, dpi));
        let dw = (px(p.dest.x + p.dest.w, dpi) - x0).max(1) as u32;
        let dh = (px(p.dest.y + p.dest.h, dpi) - y0).max(1) as u32;
        let drawn = if p.rotate {
            imageops::rotate90(&imageops::resize(&cropped, dh, dw, opts.filter))
        } else {
            imageops::resize(&cropped, dw, dh, opts.filter)
        };
        imageops::replace(&mut canvas, &drawn, x0, y0);
    }

    if opts.hints {
        for cell in &sheet.empty {
            dashed_outline(&mut canvas, *cell, dpi);
        }
    }
    Ok(canvas)
}

fn dashed_outline(canvas: &mut RgbaImage, r: Rect, dpi: f32) {
    let (x0, y0) = (px(r.x, dpi), px(r.y, dpi));
    let (x1, y1) = (px(r.x + r.w, dpi) - 1, px(r.y + r.h, dpi) - 1);
    let dash = |i: i64| (i / 6) % 2 == 0;
    let mut put = |x: i64, y: i64| {
        if x >= 0 && y >= 0 && (x as u32) < canvas.width() && (y as u32) < canvas.height() {
            canvas.put_pixel(x as u32, y as u32, HINT);
        }
    };
    for x in (x0..=x1).filter(|&x| dash(x)) {
        put(x, y0);
        put(x, y1);
    }
    for y in (y0..=y1).filter(|&y| dash(y)) {
        put(x0, y);
        put(x1, y);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::{sheets, Fit, PerSheet, Settings, Size};

    fn solid(w: u32, h: u32, c: [u8; 4]) -> Result<Arc<RgbaImage>, String> {
        Ok(Arc::new(RgbaImage::from_pixel(w, h, Rgba(c))))
    }

    #[test]
    fn a4_at_300_dpi_has_the_right_pixel_size() {
        let photos = [Size { w: 300.0, h: 200.0 }];
        let s = Settings { per_sheet: PerSheet::Fixed(1), ..Settings::default() };
        let sheet = &sheets(&photos, &[0], &s)[0];
        let img = render_sheet(sheet, &PRINT, &mut |_| solid(300, 200, [255, 0, 0, 255])).unwrap();
        assert_eq!(img.dimensions(), (2480, 3508));
    }

    #[test]
    fn photo_lands_inside_the_margin_and_paper_stays_white_outside() {
        let photos = [Size { w: 300.0, h: 200.0 }];
        let s = Settings { per_sheet: PerSheet::Fixed(1), fit: Fit::Fill, ..Settings::default() };
        let sheet = &sheets(&photos, &[0], &s)[0];
        let img = render_sheet(sheet, &PREVIEW, &mut |_| solid(300, 200, [255, 0, 0, 255])).unwrap();
        let m = px(crate::layout::MARGIN_MM, PREVIEW.dpi) as u32;
        assert_eq!(img.get_pixel(m / 2, m / 2), &PAPER);
        assert_eq!(img.get_pixel(img.width() / 2, img.height() / 2).0, [255, 0, 0, 255]);
        assert_eq!(img.get_pixel(m + 2, m + 2).0, [255, 0, 0, 255]);
    }

    #[test]
    fn a_missing_photo_stops_the_sheet() {
        let photos = [Size { w: 300.0, h: 200.0 }; 2];
        let sheet = &sheets(&photos, &[0, 1], &Settings::default())[0];
        let out = render_sheet(sheet, &PREVIEW, &mut |i| {
            if i == 1 { Err("weg".to_string()) } else { solid(30, 20, [0, 0, 255, 255]) }
        });
        assert_eq!(out.unwrap_err(), "weg");
    }

    #[test]
    fn empty_spots_are_marked_only_on_screen() {
        let photos = [Size { w: 300.0, h: 200.0 }];
        let s = Settings { per_sheet: PerSheet::Fixed(4), ..Settings::default() };
        let sheet = &sheets(&photos, &[0], &s)[0];
        let mut src = |_| solid(30, 20, [0, 0, 255, 255]);
        let screen = render_sheet(sheet, &PREVIEW, &mut src).unwrap();
        let paper = render_sheet(sheet, &CHECK, &mut src).unwrap();
        let has_hint = |img: &RgbaImage| img.pixels().any(|p| *p == HINT);
        assert!(has_hint(&screen));
        assert!(!has_hint(&paper));
    }

    #[test]
    fn grey_has_no_color_and_keeps_white_white() {
        let mut img = RgbaImage::from_pixel(2, 1, Rgba([200, 40, 90, 255]));
        img.put_pixel(1, 0, PAPER);
        to_grey(&mut img);
        let [r, g, b, a] = img.get_pixel(0, 0).0;
        assert!(r == g && g == b && a == 255 && r > 40 && r < 200);
        assert_eq!(img.get_pixel(1, 0), &PAPER);
    }
}
