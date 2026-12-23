//! Finding and decoding photos on disk.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use image::{DynamicImage, ImageDecoder, ImageReader, RgbaImage};

use crate::layout::Size;

const EXTENSIONS: &[&str] = &["jpg", "jpeg", "png", "webp", "bmp", "gif", "tif", "tiff"];

/// Photos we know about but cannot decode; she is told instead of seeing "no photos".
const UNSUPPORTED: &[&str] = &["heic", "heif", "avif", "jxl", "cr2", "cr3", "nef", "arw", "dng"];

fn has_extension(p: &Path, list: &[&str]) -> bool {
    p.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| list.contains(&e.to_ascii_lowercase().as_str()))
}

/// Changes when a file is edited, or replaced by another one of the same name
/// (every camera's USB stick has an IMG_0001.JPG).
pub type Stamp = (SystemTime, u64);

/// What one folder shows: subfolders A–Z, then photos newest first.
#[derive(Debug, Default)]
pub struct Listing {
    pub folders: Vec<(String, PathBuf)>,
    pub photos: Vec<(PathBuf, Stamp)>,
    pub unsupported: usize,
    /// The folder itself could not be read, e.g. the stick was pulled out.
    pub unreadable: bool,
}

pub fn list_dir(dir: &Path) -> Listing {
    let mut folders = Vec::new();
    let mut photos: Vec<(PathBuf, Stamp)> = Vec::new();
    let mut unsupported = 0;
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Listing { unreadable: true, ..Listing::default() };
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let path = entry.path();
        // Follows links/junctions, like Explorer does.
        let Ok(meta) = std::fs::metadata(&path) else { continue };
        if is_hidden(&name, &meta) {
            continue;
        }
        if meta.is_dir() {
            folders.push((name, path));
        } else if has_extension(&path, EXTENSIONS) {
            photos.push((path, (meta.modified().unwrap_or(SystemTime::UNIX_EPOCH), meta.len())));
        } else if has_extension(&path, UNSUPPORTED) {
            unsupported += 1;
        }
    }
    folders.sort_by_key(|(name, _)| name.to_lowercase());
    photos.sort_by_key(|(_, (modified, _))| std::cmp::Reverse(*modified));
    Listing { folders, photos, unsupported, unreadable: false }
}

/// `None` if this is not a photo we can open.
pub fn stamp(path: &Path) -> Option<Stamp> {
    let meta = std::fs::metadata(path).ok()?;
    (meta.is_file() && has_extension(path, EXTENSIONS))
        .then(|| (meta.modified().unwrap_or(SystemTime::UNIX_EPOCH), meta.len()))
}

/// Up to two small photos from inside a folder, to show what is in it. If it only
/// holds more folders, the photos come from the first of those that has some.
pub fn peek(dir: &Path, max_edge: u32) -> Vec<RgbaImage> {
    // Not endlessly: a few unreadable photos or empty folders, then give up.
    let some = |photos: Vec<(PathBuf, Stamp)>| -> Vec<RgbaImage> {
        photos.iter().take(6).filter_map(|(p, _)| load(p, max_edge).ok()).map(|(_, img)| img).take(2).collect()
    };
    let here = list_dir(dir);
    let found = some(here.photos);
    if !found.is_empty() {
        return found;
    }
    here.folders.iter().take(6).map(|(_, sub)| some(list_dir(sub).photos)).find(|v| !v.is_empty()).unwrap_or_default()
}

/// Dot-files, Windows hidden/system items, and app libraries such as
/// "Photos Library.photoslibrary" on macOS.
fn is_hidden(name: &str, meta: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const HIDDEN_OR_SYSTEM: u32 = 0x2 | 0x4;
        if meta.file_attributes() & HIDDEN_OR_SYSTEM != 0 {
            return true;
        }
    }
    #[cfg(not(windows))]
    let _ = meta;
    name.starts_with('.') || name.ends_with(".photoslibrary")
}

/// Decode a photo the right way up (camera orientation applied) and shrink it so
/// its longest side is at most `max_edge`. Returns the full upright size too.
pub fn load(path: &Path, max_edge: u32) -> Result<(Size, RgbaImage), String> {
    let err = |e: &dyn std::fmt::Display| format!("{}: {e}", path.display());
    let mut decoder = ImageReader::open(path)
        .map_err(|e| err(&e))?
        .with_guessed_format()
        .map_err(|e| err(&e))?
        .into_decoder()
        .map_err(|e| err(&e))?;
    let orientation = decoder.orientation().ok();
    let mut img = DynamicImage::from_decoder(decoder).map_err(|e| err(&e))?;
    if let Some(o) = orientation {
        img.apply_orientation(o);
    }
    let size = Size { w: img.width() as f32, h: img.height() as f32 };
    if img.width().max(img.height()) > max_edge {
        img = img.thumbnail(max_edge, max_edge);
    }
    let see_through = img.color().has_alpha();
    let mut img = img.into_rgba8();
    if see_through {
        on_white(&mut img);
    }
    Ok((size, img))
}

/// Paper is white: without this, see-through areas print in their hidden colour, often black.
fn on_white(img: &mut RgbaImage) {
    for p in img.pixels_mut() {
        let a = p[3] as u16;
        for c in &mut p.0[..3] {
            *c = ((*c as u16 * a + 255 * (255 - a)) / 255) as u8;
        }
        p[3] = 255;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::{self, File};
    use std::time::Duration;

    #[test]
    fn lists_folders_a_to_z_then_photos_newest_first() {
        let dir = std::env::temp_dir().join(format!("oma-drucker-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        for d in ["urlaub", "Garten", ".versteckt", "Fotos.photoslibrary"] {
            fs::create_dir_all(dir.join(d)).unwrap();
        }
        let t0 = SystemTime::now() - Duration::from_secs(3600);
        for (i, f) in ["alt.jpg", "neu.JPG", "mitte.png", "notiz.txt", ".hidden.jpg", "handy.HEIC"].iter().enumerate() {
            let file = File::create(dir.join(f)).unwrap();
            let age = match *f { "alt.jpg" => 0, "mitte.png" => 10, _ => 20 + i as u64 };
            file.set_modified(t0 + Duration::from_secs(age)).unwrap();
        }

        let l = list_dir(&dir);
        let folders: Vec<&str> = l.folders.iter().map(|(n, _)| n.as_str()).collect();
        let photos: Vec<String> =
            l.photos.iter().map(|(p, _)| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
        fs::remove_dir_all(&dir).unwrap();

        assert_eq!(folders, ["Garten", "urlaub"]);
        assert_eq!(photos, ["neu.JPG", "mitte.png", "alt.jpg"]);
        assert_eq!(l.unsupported, 1);
        assert!(!l.unreadable);
    }

    #[test]
    fn missing_folder_is_reported() {
        let l = list_dir(Path::new("/does/not/exist/oma"));
        assert!(l.folders.is_empty() && l.photos.is_empty() && l.unreadable);
    }

    #[test]
    fn see_through_areas_become_white() {
        let path = std::env::temp_dir().join(format!("oma-drucker-alpha-{}.png", std::process::id()));
        let mut img = RgbaImage::from_pixel(2, 1, image::Rgba([0, 0, 0, 0]));
        img.put_pixel(1, 0, image::Rgba([200, 10, 10, 255]));
        img.save(&path).unwrap();
        let (_, out) = load(&path, 100).unwrap();
        std::fs::remove_file(&path).unwrap();
        assert_eq!(out.get_pixel(0, 0).0, [255, 255, 255, 255]);
        assert_eq!(out.get_pixel(1, 0).0, [200, 10, 10, 255]);
    }
}
