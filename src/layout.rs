//! Pure page layout: which photo goes where on which sheet, and how it is
//! cropped and turned. Everything is in millimetres on an A4 sheet — no
//! images, no UI.
//!
//! Two outcomes, chosen on the start screen (`Mode`):
//! - `Cut`: equal spots to cut out with scissors; photos are turned to use the paper well.
//! - `Collage`: a finished page; every photo stays upright and keeps its shape.

pub const A4_MM: Size = Size { w: 210.0, h: 297.0 };
pub const MARGIN_MM: f32 = 8.0;
pub const GAP_MM: f32 = 4.0;
/// "Automatisch" never puts more than this many photos on one sheet.
pub const AUTO_MAX_PER_SHEET: usize = 12;
/// Turning a photo confuses more than it helps unless it gets clearly bigger.
const TURN_MIN_GAIN: f32 = 1.2;
/// A collage row may be made this much lower/higher than its photos (cropping
/// them a little) so that the page is filled neatly.
const COLLAGE_STRETCH: (f32, f32) = (0.88, 1.14);

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Size {
    pub w: f32,
    pub h: f32,
}

impl Size {
    pub fn aspect(self) -> f32 {
        self.w / self.h
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const UNIT: Rect = Rect { x: 0.0, y: 0.0, w: 1.0, h: 1.0 };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Cut,
    Collage,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Orientation {
    Portrait,
    Landscape,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fit {
    /// Photo fills its spot completely; edges get cut off.
    Fill,
    /// Whole photo is visible; white bars where the shape doesn't match.
    Whole,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PerSheet {
    Auto,
    Fixed(u32),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub mode: Mode,
    /// `Cut` only; a collage always spreads its photos automatically.
    pub per_sheet: PerSheet,
    /// `Cut` only.
    pub fit: Fit,
    pub orientation: Orientation,
    /// `Cut` only: fill one sheet with this many copies of one photo
    /// (photo, count) instead of using the selection.
    pub repeat: Option<(usize, u32)>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            mode: Mode::Cut,
            per_sheet: PerSheet::Auto,
            fit: Fit::Whole,
            orientation: Orientation::Portrait,
            repeat: None,
        }
    }
}

/// How one photo is drawn into one spot.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placement {
    /// Where the photo lands on the sheet (mm). Equals the cell for `Fit::Fill`.
    pub dest: Rect,
    /// Part of the source image to use, in 0..1 of the source (before turning).
    pub crop: Rect,
    /// Turn the source 90° clockwise before drawing.
    pub rotate: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Slot {
    /// Index into the photo list.
    pub photo: usize,
    pub cell: Rect,
    pub placement: Placement,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Sheet {
    pub size: Size,
    pub slots: Vec<Slot>,
    /// Spots with no photo: shown as "+" on screen, blank on paper.
    pub empty: Vec<Rect>,
}

pub fn sheet_size(o: Orientation) -> Size {
    match o {
        Orientation::Portrait => A4_MM,
        Orientation::Landscape => Size { w: A4_MM.h, h: A4_MM.w },
    }
}

/// Grid for a fixed "n pro Blatt" choice, as (cols, rows).
pub fn fixed_grid(n: u32, o: Orientation) -> (u32, u32) {
    let (c, r) = match n {
        1 => (1, 1),
        2 => (1, 2),
        4 => (2, 2),
        6 => (2, 3),
        9 => (3, 3),
        n => {
            let c = (n.max(1) as f32).sqrt().ceil() as u32;
            (c, n.max(1).div_ceil(c))
        }
    };
    match o {
        Orientation::Portrait => (c, r),
        Orientation::Landscape => (r, c),
    }
}

fn cell_size(cols: u32, rows: u32, o: Orientation) -> Size {
    let s = sheet_size(o);
    Size {
        w: (s.w - 2.0 * MARGIN_MM - (cols - 1) as f32 * GAP_MM) / cols as f32,
        h: (s.h - 2.0 * MARGIN_MM - (rows - 1) as f32 * GAP_MM) / rows as f32,
    }
}

/// All cells of a grid, row by row.
pub fn cells(cols: u32, rows: u32, o: Orientation) -> Vec<Rect> {
    let c = cell_size(cols, rows, o);
    (0..rows)
        .flat_map(|r| (0..cols).map(move |k| (k, r)))
        .map(|(k, r)| Rect {
            x: MARGIN_MM + k as f32 * (c.w + GAP_MM),
            y: MARGIN_MM + r as f32 * (c.h + GAP_MM),
            w: c.w,
            h: c.h,
        })
        .collect()
}

/// Fit one photo (its pixel size) into one cell.
pub fn place(photo: Size, cell: Rect, fit: Fit, allow_rotate: bool) -> Placement {
    let cell_aspect = cell.w / cell.h;
    let photo_aspect = photo.aspect();
    // Share of the cell a whole photo of this shape covers.
    let covers = |aspect: f32| (aspect / cell_aspect).min(cell_aspect / aspect);
    let rotate = allow_rotate && covers(1.0 / photo_aspect) > TURN_MIN_GAIN * covers(photo_aspect);
    let shown = if rotate { 1.0 / photo_aspect } else { photo_aspect };

    match fit {
        Fit::Whole => {
            let (w, h) = if shown > cell_aspect {
                (cell.w, cell.w / shown)
            } else {
                (cell.h * shown, cell.h)
            };
            Placement {
                dest: Rect {
                    x: cell.x + (cell.w - w) / 2.0,
                    y: cell.y + (cell.h - h) / 2.0,
                    w,
                    h,
                },
                crop: Rect::UNIT,
                rotate,
            }
        }
        Fit::Fill => {
            // Centered crop in the orientation the photo is shown in...
            let c = if shown > cell_aspect {
                let f = cell_aspect / shown;
                Rect { x: (1.0 - f) / 2.0, y: 0.0, w: f, h: 1.0 }
            } else {
                let f = shown / cell_aspect;
                Rect { x: 0.0, y: (1.0 - f) / 2.0, w: 1.0, h: f }
            };
            // ...mapped back to the unturned source (a centered crop just swaps axes).
            let crop = if rotate { Rect { x: c.y, y: c.x, w: c.h, h: c.w } } else { c };
            Placement { dest: cell, crop, rotate }
        }
    }
}

/// Automatic grid: try every column count and keep the one where the photos,
/// shown whole, cover the most paper.
pub fn best_grid(photos: &[Size], o: Orientation) -> (u32, u32) {
    let n = photos.len().max(1) as u32;
    let mut best = (1, 1);
    let mut best_score = -1.0f32;
    for c in 1..=n {
        let r = n.div_ceil(c);
        if c > 1 && (c - 1) * r >= n {
            continue; // a whole column would stay empty
        }
        let cell = cell_size(c, r, o);
        let cell = Rect { x: 0.0, y: 0.0, w: cell.w, h: cell.h };
        let score: f32 = photos
            .iter()
            .map(|&p| {
                let d = place(p, cell, Fit::Whole, true).dest;
                d.w * d.h
            })
            .sum();
        if score > best_score * 1.001 {
            best_score = score;
            best = (c, r);
        }
    }
    best
}

fn build_sheet(photos: &[Size], ids: &[usize], cols: u32, rows: u32, s: &Settings) -> Sheet {
    let all = cells(cols, rows, s.orientation);
    let slots = ids
        .iter()
        .zip(&all)
        .map(|(&photo, &cell)| Slot {
            photo,
            cell,
            placement: place(photos[photo], cell, s.fit, true),
        })
        .collect();
    Sheet {
        size: sheet_size(s.orientation),
        slots,
        empty: all[ids.len().min(all.len())..].to_vec(),
    }
}

/// Row heights and the common row width for one way of splitting the photos into rows.
struct Rows {
    width: f32,
    heights: Vec<f32>,
    score: f32,
}

/// Lay out `rows` (photo aspects per row) in a `w` x `h` area: every row is
/// equally wide, photos in a row equally high.
fn fit_rows(rows: &[&[f32]], w: f32, h: f32) -> Rows {
    let gaps = |row: &[f32]| (row.len() - 1) as f32 * GAP_MM;
    let sum = |row: &[f32]| row.iter().sum::<f32>();
    let free_h = h - (rows.len() - 1) as f32 * GAP_MM;

    let natural: f32 = rows.iter().map(|r| (w - gaps(r)) / sum(r)).sum();
    let stretch = (free_h / natural).clamp(COLLAGE_STRETCH.0, COLLAGE_STRETCH.1);
    // Still too high after the allowed crop? Make the whole block narrower.
    let width = if natural * stretch > free_h {
        let offset: f32 = rows.iter().map(|r| gaps(r) / sum(r)).sum();
        let slope: f32 = rows.iter().map(|r| 1.0 / sum(r)).sum();
        (free_h / stretch + offset) / slope
    } else {
        w
    };
    let heights: Vec<f32> = rows.iter().map(|r| (width - gaps(r)) / sum(r) * stretch).collect();

    let (mut covered, mut smallest, mut largest) = (0.0f32, f32::MAX, 0.0f32);
    for (row, &rh) in rows.iter().zip(&heights) {
        for a in *row {
            let area = (width - gaps(row)) * a / sum(row) * rh;
            covered += area;
            smallest = smallest.min(area);
            largest = largest.max(area);
        }
    }
    let kept = stretch.min(1.0 / stretch);
    // Fill the page first, then prefer little cropping and photos of similar size.
    let score = covered / (w * h) * kept.sqrt() * (smallest / largest).powf(0.15);
    Rows { width, heights, score }
}

/// The best way to break the photos (their aspects, in order) into rows on a
/// `w` x `h` area: one spot per photo, and how good it is.
fn best_rows(aspects: &[f32], w: f32, h: f32) -> (Vec<Rect>, f32) {
    let n = aspects.len();
    assert!((1..=AUTO_MAX_PER_SHEET).contains(&n));

    // At most 2^11 ways: just try them all. Bit k set = a new row starts after photo k.
    let split = |breaks: u32| {
        let mut rows: Vec<&[f32]> = Vec::new();
        let mut start = 0;
        for k in 0..n {
            if k + 1 == n || breaks & (1 << k) != 0 {
                rows.push(&aspects[start..=k]);
                start = k + 1;
            }
        }
        rows
    };
    let (rows, best) = (0..1u32 << (n - 1))
        .map(|breaks| {
            let rows = split(breaks);
            let fit = fit_rows(&rows, w, h);
            (rows, fit)
        })
        .max_by(|a, b| a.1.score.total_cmp(&b.1.score))
        .expect("at least one way");

    let total_h = best.heights.iter().sum::<f32>() + (rows.len() - 1) as f32 * GAP_MM;
    let mut y = (h - total_h) / 2.0;
    let mut spots = Vec::with_capacity(n);
    for (row, &rh) in rows.iter().zip(&best.heights) {
        let unit = (best.width - (row.len() - 1) as f32 * GAP_MM) / row.iter().sum::<f32>();
        let mut x = (w - best.width) / 2.0;
        for a in *row {
            spots.push(Rect { x, y, w: a * unit, h: rh });
            x += a * unit + GAP_MM;
        }
        y += rh + GAP_MM;
    }
    (spots, best.score)
}

/// A finished page: photos upright, in the order tapped, side by side in rows or
/// stacked in columns, whichever fills the paper better.
fn build_collage(photos: &[Size], ids: &[usize], o: Orientation) -> Sheet {
    let size = sheet_size(o);
    let (w, h) = (size.w - 2.0 * MARGIN_MM, size.h - 2.0 * MARGIN_MM);
    let aspects: Vec<f32> = ids.iter().map(|&i| photos[i].aspect()).collect();
    let (rows, rows_score) = best_rows(&aspects, w, h);
    // Columns are rows on a page lying on its side.
    let sideways: Vec<f32> = aspects.iter().map(|a| 1.0 / a).collect();
    let (columns, columns_score) = best_rows(&sideways, h, w);
    let spots = if columns_score > rows_score * 1.02 {
        columns.iter().map(|r| Rect { x: r.y, y: r.x, w: r.h, h: r.w }).collect()
    } else {
        rows
    };
    let slots = ids
        .iter()
        .zip(spots)
        .map(|(&photo, r)| {
            let cell = Rect { x: MARGIN_MM + r.x, y: MARGIN_MM + r.y, ..r };
            Slot { photo, cell, placement: place(photos[photo], cell, Fit::Fill, false) }
        })
        .collect();
    Sheet { size, slots, empty: vec![] }
}

/// Spread evenly: 13 photos become 7 + 6, not 12 + 1.
fn even_chunks(selection: &[usize]) -> std::slice::Chunks<'_, usize> {
    let count = selection.len().div_ceil(AUTO_MAX_PER_SHEET).max(1);
    selection.chunks(selection.len().div_ceil(count).max(1))
}

/// The sheets that will come out of the printer.
/// `photos` holds every photo's pixel size; `selection` indexes into it, in the order tapped.
pub fn sheets(photos: &[Size], selection: &[usize], s: &Settings) -> Vec<Sheet> {
    let o = s.orientation;
    if s.mode == Mode::Collage {
        return even_chunks(selection).map(|ids| build_collage(photos, ids, o)).collect();
    }
    if let Some((p, n)) = s.repeat {
        let (c, r) = fixed_grid(n, o);
        return vec![build_sheet(photos, &vec![p; (c * r) as usize], c, r, s)];
    }
    match s.per_sheet {
        PerSheet::Auto => even_chunks(selection)
            .map(|ids| {
                let sizes: Vec<Size> = ids.iter().map(|&i| photos[i]).collect();
                let (c, r) = best_grid(&sizes, o);
                build_sheet(photos, ids, c, r, s)
            })
            .collect(),
        PerSheet::Fixed(n) => {
            let (c, r) = fixed_grid(n, o);
            selection
                .chunks((c * r) as usize)
                .map(|ids| build_sheet(photos, ids, c, r, s))
                .collect()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LAND: Size = Size { w: 3000.0, h: 2000.0 };
    const PORT: Size = Size { w: 2000.0, h: 3000.0 };
    const SQUARE: Size = Size { w: 1000.0, h: 1000.0 };

    fn settings(per_sheet: PerSheet) -> Settings {
        Settings { per_sheet, ..Settings::default() }
    }

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 0.01
    }

    #[test]
    fn nothing_selected_means_no_sheets() {
        assert!(sheets(&[LAND], &[], &Settings::default()).is_empty());
    }

    #[test]
    fn fixed_grid_keeps_empty_spots() {
        let out = sheets(&[LAND, LAND], &[0, 1], &settings(PerSheet::Fixed(4)));
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].slots.len(), 2);
        assert_eq!(out[0].empty.len(), 2);
    }

    #[test]
    fn fixed_grid_spills_onto_more_sheets() {
        let photos = [LAND; 5];
        let out = sheets(&photos, &[0, 1, 2, 3, 4], &settings(PerSheet::Fixed(2)));
        assert_eq!(out.len(), 3);
        assert_eq!(out[2].slots.len(), 1);
    }

    #[test]
    fn selection_order_is_kept() {
        let photos = [LAND, PORT, SQUARE];
        let out = sheets(&photos, &[2, 0, 1], &settings(PerSheet::Fixed(4)));
        let order: Vec<usize> = out[0].slots.iter().map(|s| s.photo).collect();
        assert_eq!(order, vec![2, 0, 1]);
    }

    #[test]
    fn auto_uses_turning_to_pick_a_squarer_grid() {
        assert_eq!(best_grid(&[LAND; 4], Orientation::Portrait), (2, 2));
        assert_eq!(best_grid(&[LAND; 2], Orientation::Portrait), (1, 2));
    }

    #[test]
    fn auto_spreads_photos_evenly_over_sheets() {
        let photos = [LAND; 13];
        let ids: Vec<usize> = (0..13).collect();
        let out = sheets(&photos, &ids, &Settings::default());
        let counts: Vec<usize> = out.iter().map(|s| s.slots.len()).collect();
        assert_eq!(counts, vec![7, 6]);
    }

    #[test]
    fn repeat_fills_one_sheet_with_the_same_photo() {
        for n in [2, 4, 6, 9] {
            let s = Settings { repeat: Some((1, n)), ..Settings::default() };
            let out = sheets(&[LAND, PORT], &[0], &s);
            assert_eq!(out.len(), 1);
            assert_eq!(out[0].slots.len(), n as usize);
            assert!(out[0].slots.iter().all(|s| s.photo == 1));
            assert!(out[0].empty.is_empty());
        }
    }

    #[test]
    fn landscape_sheet_swaps_the_grid() {
        assert_eq!(fixed_grid(6, Orientation::Portrait), (2, 3));
        assert_eq!(fixed_grid(6, Orientation::Landscape), (3, 2));
        let s = Settings { orientation: Orientation::Landscape, ..settings(PerSheet::Fixed(2)) };
        let out = sheets(&[LAND, LAND], &[0, 1], &s);
        assert_eq!(out[0].size, Size { w: 297.0, h: 210.0 });
        assert!(out[0].slots[1].cell.x > out[0].slots[0].cell.x);
    }

    #[test]
    fn cells_stay_inside_the_margins_and_do_not_overlap() {
        for o in [Orientation::Portrait, Orientation::Landscape] {
            let page = sheet_size(o);
            let cs = cells(3, 3, o);
            assert_eq!(cs.len(), 9);
            for c in &cs {
                assert!(c.x >= MARGIN_MM - 0.01 && c.y >= MARGIN_MM - 0.01);
                assert!(c.x + c.w <= page.w - MARGIN_MM + 0.01);
                assert!(c.y + c.h <= page.h - MARGIN_MM + 0.01);
            }
            assert!(close(cs[1].x - (cs[0].x + cs[0].w), GAP_MM));
            assert!(close(cs[3].y - (cs[0].y + cs[0].h), GAP_MM));
            let last = cs[8];
            assert!(close(last.x + last.w, page.w - MARGIN_MM));
            assert!(close(last.y + last.h, page.h - MARGIN_MM));
        }
    }

    #[test]
    fn portrait_photo_turns_to_fit_a_wide_spot() {
        let wide = Rect { x: 10.0, y: 10.0, w: 150.0, h: 100.0 };
        let turned = place(PORT, wide, Fit::Whole, true);
        let upright = place(PORT, wide, Fit::Whole, false);
        assert!(turned.rotate);
        assert!(!upright.rotate);
        assert!(turned.dest.w * turned.dest.h > 2.0 * upright.dest.w * upright.dest.h);
        // A 2:3 photo turned is 3:2 — exactly fills a 3:2 spot.
        assert!(close(turned.dest.w, 150.0) && close(turned.dest.h, 100.0));
    }

    #[test]
    fn matching_and_square_photos_are_never_turned() {
        let wide = Rect { x: 0.0, y: 0.0, w: 150.0, h: 100.0 };
        let square_cell = Rect { x: 0.0, y: 0.0, w: 100.0, h: 100.0 };
        assert!(!place(LAND, wide, Fit::Fill, true).rotate);
        assert!(!place(SQUARE, wide, Fit::Fill, true).rotate);
        assert!(!place(PORT, square_cell, Fit::Fill, true).rotate);
    }

    #[test]
    fn photos_are_not_turned_for_a_tiny_gain() {
        // Six per sheet: spots are nearly square, turning would gain about 1 %.
        let spot = cells(2, 3, Orientation::Portrait)[0];
        assert!(!place(PORT, spot, Fit::Whole, true).rotate);
        assert!(!place(LAND, spot, Fit::Whole, true).rotate);
    }

    /// Every mix of 1..=12 photos in four shapes, on both paper directions.
    fn collages(mut check: impl FnMut(&[Size], &Sheet)) {
        let shapes = [LAND, PORT, SQUARE, Size { w: 4000.0, h: 3000.0 }, Size { w: 900.0, h: 1600.0 }];
        for n in 1..=AUTO_MAX_PER_SHEET {
            for seed in 0..40usize {
                let photos: Vec<Size> = (0..n).map(|i| shapes[(seed * 7 + i * i * (seed + 3) + i) % 5]).collect();
                let ids: Vec<usize> = (0..n).collect();
                for orientation in [Orientation::Portrait, Orientation::Landscape] {
                    let s = Settings { mode: Mode::Collage, orientation, ..Settings::default() };
                    let out = sheets(&photos, &ids, &s);
                    assert_eq!(out.len(), 1);
                    check(&photos, &out[0]);
                }
            }
        }
    }

    #[test]
    fn collage_keeps_every_photo_upright_in_order_and_nearly_whole() {
        collages(|photos, sheet| {
            let order: Vec<usize> = sheet.slots.iter().map(|s| s.photo).collect();
            assert_eq!(order, (0..photos.len()).collect::<Vec<_>>());
            for s in &sheet.slots {
                assert!(!s.placement.rotate);
                let kept = s.placement.crop.w * s.placement.crop.h;
                assert!(kept > 0.87, "{kept} of the photo left");
                // Not distorted: the part shown has the shape of its spot.
                let p = photos[s.photo];
                let shown = (s.placement.crop.w * p.w) / (s.placement.crop.h * p.h);
                assert!((shown / (s.cell.w / s.cell.h) - 1.0).abs() < 0.01);
            }
        });
    }

    #[test]
    fn collage_stays_inside_the_margins_without_overlap() {
        collages(|_, sheet| {
            let cs: Vec<Rect> = sheet.slots.iter().map(|s| s.cell).collect();
            for (i, a) in cs.iter().enumerate() {
                assert!(a.x > MARGIN_MM - 0.01 && a.y > MARGIN_MM - 0.01);
                assert!(a.x + a.w < sheet.size.w - MARGIN_MM + 0.01);
                assert!(a.y + a.h < sheet.size.h - MARGIN_MM + 0.01);
                for b in &cs[i + 1..] {
                    let apart_x = a.x + a.w + GAP_MM - 0.01 <= b.x || b.x + b.w + GAP_MM - 0.01 <= a.x;
                    let apart_y = a.y + a.h + GAP_MM - 0.01 <= b.y || b.y + b.h + GAP_MM - 0.01 <= a.y;
                    assert!(apart_x || apart_y);
                }
            }
        });
    }

    #[test]
    fn collage_fills_the_page_with_a_handful_of_photos() {
        let (mut worst, mut sum, mut count) = (1.0f32, 0.0, 0);
        collages(|photos, sheet| {
            if photos.len() >= 4 {
                let area: f32 = sheet.slots.iter().map(|s| s.cell.w * s.cell.h).sum();
                let page = (sheet.size.w - 2.0 * MARGIN_MM) * (sheet.size.h - 2.0 * MARGIN_MM);
                worst = worst.min(area / page);
                sum += area / page;
                count += 1;
            }
        });
        println!("collage coverage: worst {worst:.2}, average {:.2}", sum / count as f32);
        // Four squares on A4 cannot cover more than 69 % without heavy cropping.
        assert!(worst > 0.65 && sum / count as f32 > 0.88);
    }

    #[test]
    fn collage_spreads_many_photos_over_several_sheets() {
        let ids: Vec<usize> = (0..13).collect();
        let s = Settings { mode: Mode::Collage, ..Settings::default() };
        let counts: Vec<usize> = sheets(&[PORT; 13], &ids, &s).iter().map(|s| s.slots.len()).collect();
        assert_eq!(counts, vec![7, 6]);
        assert!(sheets(&[PORT], &[], &s).is_empty());
    }

    #[test]
    fn whole_fit_centers_the_photo_inside_the_cell() {
        let tall = Rect { x: 0.0, y: 0.0, w: 100.0, h: 200.0 };
        let p = place(LAND, tall, Fit::Whole, false);
        assert!(close(p.dest.w, 100.0));
        assert!(close(p.dest.h, 100.0 / 1.5));
        assert!(close(p.dest.y + p.dest.h / 2.0, 100.0));
        assert_eq!(p.crop, Rect::UNIT);
    }

    #[test]
    fn fill_crops_the_source_to_the_cell_shape() {
        let cell = Rect { x: 5.0, y: 5.0, w: 100.0, h: 100.0 };
        for (photo, rotate) in [(LAND, false), (PORT, false), (PORT, true)] {
            let p = place(photo, cell, Fit::Fill, rotate);
            assert_eq!(p.dest, cell);
            let crop_aspect = (p.crop.w * photo.w) / (p.crop.h * photo.h);
            assert!(close(crop_aspect, 1.0), "{photo:?}: {crop_aspect}");
            assert!(close(p.crop.x * 2.0 + p.crop.w, 1.0)); // centered
        }
        // Turned: the crop is given in source orientation; once turned it has the spot's 2:1 shape.
        let wide = Rect { x: 0.0, y: 0.0, w: 200.0, h: 100.0 };
        let p = place(PORT, wide, Fit::Fill, true);
        assert!(p.rotate);
        let shown_aspect = (p.crop.h * PORT.h) / (p.crop.w * PORT.w);
        assert!(close(shown_aspect, 2.0));
    }
}
