//! Moving photos around on the sheet with the mouse. Pure: which photo lies
//! under a point, and what the selection looks like after a drop.

use crate::layout::{Rect, Sheet};

fn holds(r: &Rect, x: f32, y: f32) -> bool {
    x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h
}

/// A point on a sheet, in mm.
#[derive(Clone, Copy, Debug)]
pub struct Point {
    pub sheet: usize,
    pub x: f32,
    pub y: f32,
}

pub fn photo_at(sheets: &[Sheet], p: Point) -> Option<usize> {
    sheets.get(p.sheet)?.slots.iter().find(|s| holds(&s.placement.dest, p.x, p.y)).map(|s| s.photo)
}

/// The selection after `photo` was dropped at `p`; `None` if nothing changes.
///
/// A photo from the sheet swaps places with the one it lands on, or goes to the
/// end on an empty spot. A new photo goes in front of the one it lands on.
pub fn drop_photo(selection: &[usize], sheets: &[Sheet], photo: usize, p: Point) -> Option<Vec<usize>> {
    // The whole cell counts, not only the photo in it: easier to hit.
    let sheet = sheets.get(p.sheet);
    let target = photo_at(sheets, p)
        .or_else(|| Some(sheet?.slots.iter().find(|s| holds(&s.cell, p.x, p.y))?.photo))
        .and_then(|t| selection.iter().position(|&x| x == t));
    let mut new = selection.to_vec();
    match (selection.iter().position(|&x| x == photo), target) {
        (Some(from), Some(to)) => new.swap(from, to),
        (Some(from), None) => {
            if !sheet?.empty.iter().any(|r| holds(r, p.x, p.y)) {
                return None;
            }
            new.remove(from);
            new.push(photo);
        }
        (None, Some(to)) => new.insert(to, photo),
        (None, None) => new.push(photo),
    }
    (new != selection).then_some(new)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::{PerSheet, Settings, Size, sheets};

    /// Photos 0..n selected, four spots per sheet.
    fn four_per_sheet(selection: &[usize]) -> Vec<Sheet> {
        let s = Settings { per_sheet: PerSheet::Fixed(4), ..Settings::default() };
        sheets(&[Size { w: 200.0, h: 300.0 }; 9], selection, &s)
    }

    fn middle(sheet: usize, r: Rect) -> Point {
        Point { sheet, x: r.x + r.w / 2.0, y: r.y + r.h / 2.0 }
    }

    #[test]
    fn photos_on_the_sheet_swap_places() {
        let sel = [5, 6, 7];
        let sh = four_per_sheet(&sel);
        let on_7 = middle(0, sh[0].slots[2].cell);
        assert_eq!(photo_at(&sh, on_7), Some(7));
        assert_eq!(drop_photo(&sel, &sh, 5, on_7), Some(vec![7, 6, 5]));
        assert_eq!(drop_photo(&sel, &sh, 7, on_7), None);
    }

    #[test]
    fn an_empty_spot_means_the_end_and_the_margin_means_nothing() {
        let sel = [5, 6, 7];
        let sh = four_per_sheet(&sel);
        assert_eq!(drop_photo(&sel, &sh, 5, middle(0, sh[0].empty[0])), Some(vec![6, 7, 5]));
        assert_eq!(drop_photo(&sel, &sh, 5, Point { sheet: 0, x: 1.0, y: 1.0 }), None);
        assert_eq!(drop_photo(&sel, &sh, 5, Point { sheet: 9, x: 50.0, y: 50.0 }), None);
    }

    #[test]
    fn a_new_photo_goes_where_it_is_dropped() {
        let sel = [5, 6, 7];
        let sh = four_per_sheet(&sel);
        assert_eq!(drop_photo(&sel, &sh, 1, middle(0, sh[0].slots[1].cell)), Some(vec![5, 1, 6, 7]));
        assert_eq!(drop_photo(&sel, &sh, 1, Point { sheet: 0, x: 1.0, y: 1.0 }), Some(vec![5, 6, 7, 1]));
        assert_eq!(drop_photo(&[], &[], 1, Point { sheet: 0, x: 50.0, y: 50.0 }), Some(vec![1]));
    }
}
