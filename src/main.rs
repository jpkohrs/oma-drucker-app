#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod arrange;
mod clicks;
mod layout;
mod photos;
mod print;
mod render;

use std::cell::RefCell;
use std::convert::Infallible;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use clicks::{ClickGuard, Target};
use image::RgbaImage;
use layout::{Fit, Mode, Orientation, PerSheet, Settings, Size};
use photos::Stamp;
use rayon::prelude::*;
use slint::{Image, Model, ModelRc, Rgba8Pixel, SharedPixelBuffer, SharedString, VecModel};

slint::include_modules!();

const THUMB_EDGE: u32 = 240;
/// The photos on a folder tile.
const PEEK_EDGE: u32 = 140;
/// Big enough for a sharp preview of a full-sheet photo on a HiDPI screen.
const PREVIEW_EDGE: u32 = 1400;
/// A4 at 300 dpi is 3508 px on the long side.
const PRINT_EDGE: u32 = 3600;
/// Up to this many sheets are drawn completely before anything is sent to the printer.
const DRAW_AHEAD: usize = 4;
/// "Ein Foto mehrmals" starts with this many copies.
const REPEAT_DEFAULT: u32 = 4;

/// A slip of the mouse should not empty the paper tray.
const MAX_COPIES: u32 = 20;

struct Photo {
    path: PathBuf,
    stamp: Stamp,
    /// Could not be opened.
    broken: bool,
    /// Upright pixel size; `None` until the thumbnail has loaded.
    size: Option<Size>,
    thumb: Option<Arc<RgbaImage>>,
    thumb_img: Option<Image>,
    preview: Option<Arc<RgbaImage>>,
    preview_requested: bool,
}

impl Photo {
    fn new(path: PathBuf, stamp: Stamp) -> Self {
        Photo { path, stamp, broken: false, size: None, thumb: None, thumb_img: None, preview: None, preview_requested: false }
    }
}

/// What a gallery tile stands for.
#[derive(Clone)]
enum Row {
    Folder(PathBuf),
    Photo(usize),
}

/// The last screen before printing: which printer, color or not, how often.
/// Printer and paper settings stay as they are until the program is closed.
#[derive(Default)]
struct Check {
    open: bool,
    printers: Vec<String>,
    chosen: String,
    /// `None` while the printer has not answered yet.
    setup: Option<print::Setup>,
    grey: bool,
    copies: u32,
    /// The driver's own settings window is open.
    settings_open: bool,
    /// Counts questions to printers, so a late answer to an old one is ignored.
    request: u64,
}

/// All state lives on the UI thread. Worker threads hand results back through
/// `slint::invoke_from_event_loop` + `deliver`.
struct App {
    ui: slint::Weak<AppWindow>,
    /// Every photo seen so far, in any folder. Indices are stable, so a
    /// selection can span folders and thumbnails survive going back and forth.
    photos: Vec<Photo>,
    by_path: HashMap<PathBuf, usize>,
    /// "Eigene Bilder" — where the browser starts.
    home: PathBuf,
    dir: PathBuf,
    history: Vec<PathBuf>,
    rows: Vec<Row>,
    row_of_photo: HashMap<usize, usize>,
    entries: Rc<VecModel<Entry>>,
    /// Photos shown on the folder tiles. Kept, so going back shows them at once.
    peeks: HashMap<PathBuf, Vec<Image>>,
    sheet_views: Rc<VecModel<SheetView>>,
    /// Bumped on every folder change so thumbnail work for a folder she left stops.
    generation: Arc<AtomicU64>,
    /// One line under the folder name: empty, unreadable, or some photos can't be opened.
    folder_note: String,
    /// `None` = start screen. The selection survives going back there.
    mode: Option<Mode>,
    selection: Vec<usize>,
    /// The selection before the last photo(s) were taken out, for "Rückgängig".
    undo: Option<Vec<usize>>,
    per_sheet: PerSheet,
    equal_size: bool,
    collage_orientation: Orientation,
    repeat_mode: bool,
    repeat_photo: Option<usize>,
    repeat_count: u32,
    clicks: ClickGuard,
    check: Check,
    /// The folder window is open.
    picking: bool,
    /// Text on the locked print button while sheets are being prepared.
    printing: Option<String>,
    status: String,
    status_is_error: bool,
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

type Job = Box<dyn FnOnce(&mut App)>;

/// Run `job` on the app state. Modal windows (print dialog, file picker) keep
/// the event loop spinning while we may still hold the state, so if it is busy
/// try again a moment later instead of panicking.
fn deliver(job: Job) {
    let busy = APP.with(|a| match a.try_borrow_mut() {
        Ok(mut app) => {
            if let Some(app) = app.as_mut() {
                job(app);
            }
            None
        }
        Err(_) => Some(job),
    });
    if let Some(job) = busy {
        slint::Timer::single_shot(Duration::from_millis(150), move || deliver(job));
    }
}

fn with_app<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|a| a.try_borrow_mut().ok()?.as_mut().map(f))
}

fn to_slint(img: &RgbaImage) -> Image {
    Image::from_rgba8(SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(
        img.as_raw(),
        img.width(),
        img.height(),
    ))
}

fn blatt(n: usize) -> String {
    if n == 1 { "1 Blatt".into() } else { format!("{n} Blätter") }
}

fn preview_pool() -> &'static rayon::ThreadPool {
    static POOL: OnceLock<rayon::ThreadPool> = OnceLock::new();
    POOL.get_or_init(|| rayon::ThreadPoolBuilder::new().num_threads(2).build().unwrap())
}

/// Decode thumbnails in the background, giving up once another folder is opened.
fn load_thumbs(items: Vec<(usize, PathBuf)>, generation: u64, current: Arc<AtomicU64>) {
    if items.is_empty() {
        return;
    }
    rayon::spawn(move || {
        items.into_par_iter().for_each(|(i, path)| {
            if current.load(Ordering::Relaxed) != generation {
                return;
            }
            match photos::load(&path, THUMB_EDGE) {
                Ok((size, img)) => {
                    let _ = slint::invoke_from_event_loop(move || {
                        deliver(Box::new(move |app| app.thumb_loaded(i, size, img)))
                    });
                }
                Err(e) => {
                    eprintln!("{e}");
                    let _ = slint::invoke_from_event_loop(move || {
                        deliver(Box::new(move |app| app.thumb_failed(i)))
                    });
                }
            }
        });
    });
}

/// Look into the folders on screen, giving up once another one is opened.
fn load_peeks(folders: Vec<PathBuf>, generation: u64, current: Arc<AtomicU64>) {
    if folders.is_empty() {
        return;
    }
    rayon::spawn(move || {
        folders.into_par_iter().for_each(|dir| {
            if current.load(Ordering::Relaxed) != generation {
                return;
            }
            let images = photos::peek(&dir, PEEK_EDGE);
            let _ = slint::invoke_from_event_loop(move || {
                deliver(Box::new(move |app| app.peek_loaded(dir, images)))
            });
        });
    });
}

fn fotos(n: usize) -> String {
    if n == 1 { "1 Foto".into() } else { format!("{n} Fotos") }
}

impl App {
    fn cutting(&self) -> bool {
        self.mode != Some(Mode::Collage)
    }

    fn repeating(&self) -> bool {
        self.cutting() && self.repeat_mode
    }

    fn settings(&self) -> Settings {
        Settings {
            mode: self.mode.unwrap_or(Mode::Cut),
            per_sheet: self.per_sheet,
            // Copies of one photo are equal anyway, no need to crop them.
            fit: if self.equal_size && !self.repeating() { Fit::Fill } else { Fit::Whole },
            // Paper that gets cut up has no "right way up".
            orientation: if self.cutting() { Orientation::Portrait } else { self.collage_orientation },
            repeat: self.repeating().then_some(self.repeat_photo.map(|p| (p, self.repeat_count))).flatten(),
        }
    }

    fn current_sheets(&self) -> Vec<layout::Sheet> {
        let s = self.settings();
        if self.repeating() && s.repeat.is_none() {
            return vec![];
        }
        let sizes: Vec<Size> = self
            .photos
            .iter()
            .map(|p| p.size.unwrap_or(Size { w: 3.0, h: 2.0 }))
            .collect();
        layout::sheets(&sizes, &self.selection, &s)
    }

    fn photo_id(&mut self, path: PathBuf, stamp: Stamp) -> usize {
        if let Some(&i) = self.by_path.get(&path) {
            if self.photos[i].stamp != stamp {
                // Edited, or another stick with the same file names: load it again.
                self.photos[i] = Photo::new(path, stamp);
            }
            return i;
        }
        let i = self.photos.len();
        self.by_path.insert(path.clone(), i);
        self.photos.push(Photo::new(path, stamp));
        i
    }

    fn folder_title(&self) -> String {
        match self.dir.strip_prefix(&self.home) {
            Ok(rest) => std::iter::once("Meine Bilder".to_string())
                .chain(rest.components().map(|c| c.as_os_str().to_string_lossy().into_owned()))
                .collect::<Vec<_>>()
                .join(" › "),
            Err(_) => self.dir.display().to_string(),
        }
    }

    /// Show `dir` in the browser. `remember` = "Zurück" should come back here.
    fn open_dir(&mut self, dir: PathBuf, remember: bool) {
        let listing = photos::list_dir(&dir);
        let previous = std::mem::replace(&mut self.dir, dir);
        if remember && previous != self.dir {
            self.history.push(previous);
        }
        let generation = self.generation.fetch_add(1, Ordering::Relaxed) + 1;

        self.rows.clear();
        self.row_of_photo.clear();
        let mut entries = Vec::new();
        let mut to_load = Vec::new();
        let mut to_peek = Vec::new();
        for (name, path) in listing.folders {
            let peek = self.peeks.get(&path).cloned().unwrap_or_default();
            entries.push(Entry { is_folder: true, name: name.into(), peek: peek.as_slice().into(), photo: -1, ..Default::default() });
            to_peek.push(path.clone());
            self.rows.push(Row::Folder(path));
        }
        self.folder_note = if listing.unreadable {
            "Dieser Ordner lässt sich nicht öffnen. Steckt der USB-Stick noch?".into()
        } else if listing.unsupported > 0 {
            format!("{} in diesem Ordner kann dieses Programm nicht öffnen.", fotos(listing.unsupported))
        } else if entries.is_empty() && listing.photos.is_empty() {
            "In diesem Ordner sind keine Fotos.".into()
        } else {
            String::new()
        };
        for (path, stamp) in listing.photos {
            let id = self.photo_id(path.clone(), stamp);
            self.row_of_photo.insert(id, self.rows.len());
            self.rows.push(Row::Photo(id));
            let p = &self.photos[id];
            entries.push(Entry {
                image: p.thumb_img.clone().unwrap_or_default(),
                loaded: p.size.is_some(),
                photo: id as i32,
                ..Default::default()
            });
            if p.size.is_none() {
                to_load.push((id, path));
            }
        }
        self.entries.set_vec(entries);
        load_thumbs(to_load, generation, self.generation.clone());
        load_peeks(to_peek, generation, self.generation.clone());
        self.refresh();
    }

    fn open_row(&mut self, r: usize) {
        match self.rows.get(r).cloned() {
            Some(Row::Folder(path)) => {
                self.set_status("", false);
                self.open_dir(path, true);
                self.clicks.new_screen(Instant::now());
            }
            Some(Row::Photo(i)) => self.change(|app| {
                if app.photos[i].broken {
                    return;
                }
                if app.repeating() {
                    app.repeat_photo = Some(i);
                } else if let Some(pos) = app.selection.iter().position(|&x| x == i) {
                    app.undo = Some(app.selection.clone());
                    app.selection.remove(pos);
                } else {
                    app.undo = None;
                    app.selection.push(i);
                }
            }),
            None => {}
        }
    }

    fn thumb_loaded(&mut self, i: usize, size: Size, img: RgbaImage) {
        let image = to_slint(&img);
        let photo = &mut self.photos[i];
        photo.size = Some(size);
        photo.thumb = Some(Arc::new(img));
        photo.thumb_img = Some(image.clone());
        if let Some(&r) = self.row_of_photo.get(&i)
            && let Some(mut row) = self.entries.row_data(r)
        {
            row.image = image;
            row.loaded = true;
            self.entries.set_row_data(r, row);
        }
        if self.selection.contains(&i) {
            self.refresh();
        }
    }

    fn peek_loaded(&mut self, dir: PathBuf, images: Vec<RgbaImage>) {
        let images: Vec<Image> = images.iter().map(to_slint).collect();
        let row = self.rows.iter().position(|r| matches!(r, Row::Folder(p) if *p == dir));
        if let Some(r) = row
            && let Some(mut entry) = self.entries.row_data(r)
        {
            entry.peek = images.as_slice().into();
            self.entries.set_row_data(r, entry);
        }
        self.peeks.insert(dir, images);
    }

    /// Photos or folders dragged here from Explorer.
    fn files_dropped(&mut self, paths: Vec<PathBuf>) {
        if self.check.open || self.printing.is_some() {
            return;
        }
        let mut refused = 0;
        let mut dropped = Vec::new();
        for path in &paths {
            match photos::stamp(path) {
                Some(stamp) => dropped.push(self.photo_id(path.clone(), stamp)),
                None if path.is_dir() => {}
                None => refused += 1,
            }
        }
        let to_load = dropped
            .iter()
            .filter(|&&i| self.photos[i].size.is_none())
            .map(|&i| (i, self.photos[i].path.clone()))
            .collect();
        // Not tied to a folder: opening another one must not stop these.
        load_thumbs(to_load, 0, Arc::default());
        self.change(|app| {
            if app.repeating() {
                app.repeat_photo = dropped.last().copied().or(app.repeat_photo);
                return;
            }
            for i in dropped {
                if !app.selection.contains(&i) {
                    app.selection.push(i);
                    app.undo = None;
                }
            }
        });
        if refused > 0 {
            self.set_status(match refused {
                1 => "Eine Datei davon ist kein Foto, das dieses Programm öffnen kann.".into(),
                n => format!("{n} Dateien davon sind keine Fotos, die dieses Programm öffnen kann."),
            }, true);
            self.refresh();
        }
        if let Some(dir) = paths.into_iter().find(|p| p.is_dir()) {
            self.open_dir(dir, true);
        }
    }

    /// From 0..1 across a sheet to mm.
    fn point(&self, sheet: i32, x: f32, y: f32) -> arrange::Point {
        let size = layout::sheet_size(self.settings().orientation);
        // -1 becomes a sheet that does not exist.
        arrange::Point { sheet: sheet as usize, x: x * size.w, y: y * size.h }
    }

    fn photo_dropped(&mut self, photo: usize, at: arrange::Point) {
        if self.repeating() {
            return self.change(|app| app.repeat_photo = Some(photo));
        }
        if let Some(new) = arrange::drop_photo(&self.selection, &self.current_sheets(), photo, at) {
            self.change(|app| {
                let before = std::mem::replace(&mut app.selection, new);
                app.undo = (before.len() == app.selection.len()).then_some(before);
            });
        }
    }

    fn take_out(&mut self, photo: usize) {
        self.change(|app| {
            app.undo = Some(app.selection.clone());
            app.selection.retain(|&i| i != photo);
        });
        // The next photo's × may be under the mouse now.
        self.clicks.new_screen(Instant::now());
    }

    /// Update the sheets in place: rebuilding them would drop a click in progress.
    fn show_sheets(&self, sheets: &[layout::Sheet], images: Vec<Image>) {
        let editable = !self.repeating() && !self.check.open;
        for (n, (sheet, image)) in sheets.iter().zip(images).enumerate() {
            let slots: Vec<SheetSlot> = sheet
                .slots
                .iter()
                .filter(|_| editable)
                .map(|s| {
                    let (d, size) = (s.placement.dest, sheet.size);
                    SheetSlot {
                        photo: s.photo as i32,
                        x: d.x / size.w,
                        y: d.y / size.h,
                        w: d.w / size.w,
                        h: d.h / size.h,
                    }
                })
                .collect();
            match self.sheet_views.row_data(n) {
                Some(old) if old.slots.iter().eq(slots.iter().cloned()) => {
                    self.sheet_views.set_row_data(n, SheetView { image, slots: old.slots })
                }
                Some(_) => self.sheet_views.set_row_data(n, SheetView { image, slots: slots.as_slice().into() }),
                None => self.sheet_views.push(SheetView { image, slots: slots.as_slice().into() }),
            }
        }
        while self.sheet_views.row_count() > sheets.len() {
            self.sheet_views.remove(self.sheet_views.row_count() - 1);
        }
    }

    fn thumb_failed(&mut self, i: usize) {
        if self.selection.contains(&i) || self.repeat_photo == Some(i) {
            // Dragged in from Explorer, so it never had a tile saying so.
            self.selection.retain(|&x| x != i);
            self.repeat_photo = self.repeat_photo.filter(|&x| x != i);
            let name = self.photos[i].path.file_name().unwrap_or_default().to_string_lossy().into_owned();
            self.set_status(format!("„{name}“ lässt sich nicht öffnen."), true);
            self.refresh();
        }
        self.photos[i].broken = true;
        if let Some(&r) = self.row_of_photo.get(&i)
            && let Some(mut row) = self.entries.row_data(r)
        {
            row.broken = true;
            self.entries.set_row_data(r, row);
        }
    }

    fn preview_loaded(&mut self, i: usize, img: RgbaImage) {
        self.photos[i].preview = Some(Arc::new(img));
        self.refresh();
    }

    /// Start loading sharper copies for every photo currently on a sheet.
    fn request_previews(&mut self, sheets: &[layout::Sheet]) {
        for slot in sheets.iter().flat_map(|s| &s.slots) {
            let i = slot.photo;
            let photo = &mut self.photos[i];
            if photo.preview.is_some() || photo.preview_requested {
                continue;
            }
            photo.preview_requested = true;
            let path = photo.path.clone();
            preview_pool().spawn(move || {
                if let Ok((_, img)) = photos::load(&path, PREVIEW_EDGE) {
                    let _ = slint::invoke_from_event_loop(move || {
                        deliver(Box::new(move |app| app.preview_loaded(i, img)))
                    });
                }
            });
        }
    }

    /// Best copy we have right now: preview, else thumbnail, else a grey tile.
    fn preview_source(&self, i: usize) -> Arc<RgbaImage> {
        let p = &self.photos[i];
        p.preview
            .clone()
            .or_else(|| p.thumb.clone())
            .unwrap_or_else(|| Arc::new(RgbaImage::from_pixel(3, 2, image::Rgba([232, 228, 220, 255]))))
    }

    fn refresh(&mut self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let s = self.settings();
        let repeating = self.repeating();

        for (r, row) in self.rows.iter().enumerate() {
            let Row::Photo(i) = *row else { continue };
            let (selected, badge): (bool, SharedString) = if repeating {
                let on = self.repeat_photo == Some(i);
                (on, if on { "↻".into() } else { "".into() })
            } else {
                match self.selection.iter().position(|&x| x == i) {
                    Some(n) => (true, (n + 1).to_string().into()),
                    None => (false, "".into()),
                }
            };
            if let Some(mut entry) = self.entries.row_data(r)
                && (entry.selected != selected || entry.badge != badge)
            {
                entry.selected = selected;
                entry.badge = badge;
                self.entries.set_row_data(r, entry);
            }
        }

        let sheets = self.current_sheets();
        self.request_previews(&sheets);
        let (look, grey) = if self.check.open { (&render::CHECK, !self.in_color()) } else { (&render::PREVIEW, false) };
        let images: Vec<Image> = sheets
            .iter()
            .map(|sheet| {
                let Ok(mut img) =
                    render::render_sheet::<Infallible>(sheet, look, &mut |i| Ok(self.preview_source(i)));
                if grey {
                    render::to_grey(&mut img);
                }
                to_slint(&img)
            })
            .collect();

        ui.set_mode(match self.mode {
            None => 0,
            Some(Mode::Cut) => 1,
            Some(Mode::Collage) => 2,
        });
        ui.set_has_empty_spots(sheets.iter().any(|s| !s.empty.is_empty()));
        self.show_sheets(&sheets, images);
        ui.set_per_sheet(match (repeating, self.per_sheet) {
            (true, _) => self.repeat_count as i32,
            (false, PerSheet::Auto) => 0,
            (false, PerSheet::Fixed(n)) => n as i32,
        });
        ui.set_repeat(repeating);
        ui.set_equal_size(self.equal_size);
        ui.set_landscape(s.orientation == Orientation::Landscape);
        ui.set_has_selection(!repeating && !self.selection.is_empty());
        ui.set_can_undo(!repeating && self.undo.is_some());
        ui.set_folder_title(self.folder_title().into());
        ui.set_can_go_back(!self.history.is_empty());
        ui.set_folder_note(self.folder_note.as_str().into());
        ui.set_selection_text(if repeating { "".into() } else { self.selection_text().into() });
        ui.set_can_print(!sheets.is_empty() && self.printing.is_none());
        ui.set_print_sub(match &self.printing {
            Some(text) => text.as_str().into(),
            None if sheets.is_empty() => "erst Fotos wählen".into(),
            None => blatt(sheets.len()).into(),
        });
        ui.set_printing(self.printing.is_some());
        self.refresh_check(&ui, sheets.len());
        ui.set_start_note(match (self.status.as_str(), self.selection.len()) {
            ("", 0) => "".into(),
            ("", n) => format!("{} ausgewählt", fotos(n)).into(),
            (status, _) => status.into(),
        });
        ui.set_status(self.status.as_str().into());
        ui.set_status_is_error(self.status_is_error);
    }

    fn refresh_check(&self, ui: &AppWindow, sheets: usize) {
        let c = &self.check;
        ui.set_checking(c.open);
        if !c.open {
            return;
        }
        let names: Vec<SharedString> = c.printers.iter().map(Into::into).collect();
        ui.set_printers(ModelRc::new(VecModel::from(names)));
        ui.set_printer(c.printers.iter().position(|n| *n == c.chosen).map_or(-1, |i| i as i32));
        ui.set_can_color(c.setup.as_ref().is_none_or(|s| s.can_color));
        ui.set_in_color(self.in_color());
        ui.set_copies(c.copies as i32);
        ui.set_check_locked(self.check_locked());
        ui.set_printer_ready(c.setup.is_some());
        ui.set_check_sub(if let Some(text) = &self.printing {
            text.as_str().into()
        } else if c.setup.is_some() {
            let how = if self.in_color() { "farbig" } else { "schwarz-weiß" };
            format!("{}, {how}", blatt(sheets * c.copies as usize)).into()
        } else if self.status_is_error {
            "Kein Drucker bereit".into()
        } else {
            "Drucker wird gesucht …".into()
        });
    }

    fn in_color(&self) -> bool {
        !self.check.grey && self.check.setup.as_ref().is_none_or(|s| s.can_color)
    }

    /// Nothing may change while sheets are being prepared or the driver's window is open.
    fn check_locked(&self) -> bool {
        self.printing.is_some() || self.check.settings_open
    }

    fn choice(&self) -> print::Choice {
        print::Choice {
            orientation: self.settings().orientation,
            color: self.in_color(),
            copies: self.check.copies,
        }
    }

    /// Show the check screen right away; the printers are looked up meanwhile.
    fn open_check(&mut self) {
        if self.printing.is_some() || self.current_sheets().is_empty() {
            return;
        }
        self.check.open = true;
        self.check.copies = 1;
        self.set_status("", false);
        self.check.request += 1;
        let request = self.check.request;
        in_background(request, print::printers, App::printers_found);
        self.refresh();
        self.clicks.new_screen(Instant::now());
    }

    fn close_check(&mut self) {
        self.check.open = false;
        // An error may name a photo by the number on its tile, so it stays readable.
        if !self.status_is_error {
            self.set_status("", false);
        }
        self.refresh();
        self.clicks.new_screen(Instant::now());
    }

    fn printers_found(&mut self, found: Result<print::Found, String>) {
        let found = match found {
            Ok(found) => found,
            Err(e) => return self.no_printer(e),
        };
        self.check.printers = found.names;
        if self.check.setup.is_some() && self.check.printers.contains(&self.check.chosen) {
            return self.refresh();
        }
        let first = self.check.printers.iter().find(|n| **n == found.default).or(self.check.printers.first());
        match first.cloned() {
            Some(name) => self.choose_printer(name),
            None => self.no_printer("Kein Drucker gefunden. Ist er eingeschaltet und angeschlossen?".into()),
        }
    }

    fn choose_printer(&mut self, name: String) {
        self.check.chosen = name.clone();
        self.check.setup = None;
        self.check.request += 1;
        self.set_status("", false);
        in_background(self.check.request, move || print::Setup::load(&name), |app, setup| match setup {
            Ok(setup) => {
                app.check.setup = Some(setup);
                app.refresh();
            }
            Err(e) => app.no_printer(e),
        });
        self.refresh();
    }

    fn no_printer(&mut self, why: String) {
        self.check.setup = None;
        self.set_status(why, true);
        self.refresh();
    }

    /// Paper type and quality: only the driver knows them, so its own window opens.
    fn open_paper_settings(&mut self) {
        let Some(setup) = self.check.setup.clone() else { return };
        self.check.settings_open = true;
        self.set_status("", false);
        self.check.request += 1;
        let (choice, owner) = (self.choice(), own_window());
        in_background(self.check.request, move || setup.edit(choice, owner), |app, answer| {
            app.check.settings_open = false;
            match answer {
                Ok(Some((setup, color))) => {
                    app.check.setup = Some(setup);
                    app.check.grey = !color;
                }
                Ok(None) => {}
                Err(e) => app.set_status(e, true),
            }
            app.refresh();
            app.clicks.new_screen(Instant::now());
        });
        self.refresh();
    }

    fn selection_text(&self) -> String {
        let n = self.selection.len();
        if n == 0 {
            return if self.undo.is_some() {
                "Kein Foto ausgewählt. Ihre Fotos bleiben erhalten.".into()
            } else {
                "Noch kein Foto ausgewählt".into()
            };
        }
        let elsewhere = self.selection.iter().filter(|i| !self.row_of_photo.contains_key(i)).count();
        match elsewhere {
            0 => format!("{} ausgewählt", fotos(n)),
            e if e == n => format!("{} ausgewählt, in anderen Ordnern", fotos(n)),
            e => format!("{} ausgewählt, {e} davon in anderen Ordnern", fotos(n)),
        }
    }

    fn set_status(&mut self, text: impl Into<String>, is_error: bool) {
        self.status = text.into();
        self.status_is_error = is_error;
    }

    fn change(&mut self, f: impl FnOnce(&mut App)) {
        f(self);
        if self.printing.is_none() {
            self.set_status("", false);
        }
        self.refresh();
    }

    fn set_mode(&mut self, mode: Option<Mode>) {
        self.change(|app| app.mode = mode);
        self.clicks.new_screen(Instant::now());
    }
}

/// Run `job` for a click on `target`, unless it is the second half of a double-click.
fn on_click(target: Target, job: impl FnOnce(&mut App) + 'static) {
    // Taken now: a job that has to wait must not look like a later click.
    let now = Instant::now();
    deliver(Box::new(move |app| {
        if app.clicks.allow(target, now) {
            job(app);
        }
    }));
}

/// Same, for the check screen: also ignored while that screen is locked.
fn on_check_click(target: Target, job: impl FnOnce(&mut App) + 'static) {
    on_click(target, move |app| {
        if app.check.open && !app.check_locked() {
            job(app);
        }
    });
}

/// Ask a printer something without freezing the window. A frozen window collects
/// every impatient click and plays them all back afterwards.
fn in_background<T: Send + 'static>(
    request: u64,
    ask: impl FnOnce() -> Result<T, String> + Send + 'static,
    answer: fn(&mut App, Result<T, String>),
) {
    std::thread::spawn(move || {
        // A crashing printer driver call must not leave the screen locked.
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(ask))
            .unwrap_or_else(|_| Err("Etwas ist schiefgegangen.".into()));
        let _ = slint::invoke_from_event_loop(move || {
            deliver(Box::new(move |app| {
                if app.check.open && app.check.request == request {
                    answer(app, result);
                }
            }))
        });
    });
}

/// The window the user just clicked in, i.e. ours.
fn own_window() -> isize {
    #[cfg(windows)]
    return unsafe { windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow() }.0 as isize;
    #[cfg(not(windows))]
    0
}

/// Explorer reports dropped files one by one; collect them, then add them together.
fn file_dropped(path: PathBuf) {
    thread_local! {
        static WAITING: RefCell<Vec<PathBuf>> = const { RefCell::new(vec![]) };
    }
    WAITING.with_borrow_mut(|w| {
        w.push(path);
        if w.len() == 1 {
            slint::Timer::single_shot(Duration::from_millis(80), || {
                let paths = WAITING.take();
                deliver(Box::new(move |app| app.files_dropped(paths)));
            });
        }
    });
}

/// Files dragged over or onto the window. Slint itself does not report those.
fn watch_file_drops(ui: &AppWindow) {
    use slint::winit_030::{EventResult, WinitWindowAccessor, winit::event::WindowEvent};
    let weak = ui.as_weak();
    ui.window().on_winit_window_event(move |_, event| {
        let hovering = match event {
            WindowEvent::HoveredFile(_) => true,
            WindowEvent::HoveredFileCancelled => false,
            WindowEvent::DroppedFile(path) => {
                file_dropped(path.clone());
                false
            }
            _ => return EventResult::Propagate,
        };
        if let Some(ui) = weak.upgrade() {
            ui.set_files_hovering(hovering);
        }
        EventResult::Propagate
    });
}

/// Asking for this before the window is on screen goes wrong on Windows: Slint still
/// applies the normal size then, leaving a "maximised" window that fills half the screen.
fn maximize_once_shown(weak: slint::Weak<AppWindow>) {
    use slint::winit_030::WinitWindowAccessor;
    slint::Timer::single_shot(Duration::from_millis(20), move || {
        let Some(ui) = weak.upgrade() else { return };
        match ui.window().with_winit_window(|w| w.is_visible().unwrap_or(true)) {
            Some(true) => ui.window().set_maximized(true),
            _ => maximize_once_shown(weak),
        }
    });
}

fn pick_folder() {
    let now = Instant::now();
    let Some((start, ui)) = with_app(|app| {
        let go = !app.picking && app.clicks.allow(Target::PickFolder, now);
        app.picking |= go;
        go.then(|| (app.dir.clone(), app.ui.upgrade()))
    })
    .flatten() else {
        return;
    };
    // Modal: keep the state unborrowed while it is open.
    let mut dialog = rfd::FileDialog::new().set_title("Ordner mit Fotos wählen").set_directory(start);
    if let (true, Some(ui)) = (cfg!(windows), &ui) {
        // Keeps it in front of our window, which takes no clicks meanwhile.
        dialog = dialog.set_parent(&ui.window().window_handle());
    }
    let picked = dialog.pick_folder();
    deliver(Box::new(move |app| {
        app.picking = false;
        if let Some(dir) = picked {
            app.set_status("", false);
            app.open_dir(dir, true);
        }
        // Clicks that piled up behind the window arrive now.
        app.clicks.new_screen(Instant::now());
    }));
}

/// Everything the print thread needs, copied out of the app state.
struct PrintJob {
    sheets: Vec<layout::Sheet>,
    paths: HashMap<usize, PathBuf>,
    /// The number on the photo's tile, to tell her which one is meant.
    numbers: HashMap<usize, usize>,
    color: bool,
}

impl PrintJob {
    fn load(&self, id: usize) -> Result<Arc<RgbaImage>, String> {
        let path = &self.paths[&id];
        photos::load(path, PRINT_EDGE).map(|(_, img)| Arc::new(img)).map_err(|e| {
            eprintln!("{e}");
            let which = match self.numbers.get(&id) {
                Some(n) => format!("Foto Nr. {n}"),
                None => "Das Foto".into(),
            };
            format!("{which} lässt sich nicht mehr öffnen. Steckt der USB-Stick noch?")
        })
    }

    fn draw(&self, i: usize) -> Result<RgbaImage, String> {
        // Only the latest photo is kept: enough for one photo repeated, and
        // twelve full-size photos at once would need over a gigabyte.
        let mut last: Option<(usize, Arc<RgbaImage>)> = None;
        let mut sheet = render::render_sheet::<String>(&self.sheets[i], &render::PRINT, &mut |id| {
            if let Some((_, img)) = last.as_ref().filter(|(l, _)| *l == id) {
                return Ok(img.clone());
            }
            last = None;
            let img = self.load(id)?;
            last = Some((id, img.clone()));
            Ok(img)
        })?;
        if !self.color {
            render::to_grey(&mut sheet);
        }
        Ok(sheet)
    }

    /// Runs on the print thread.
    fn run(&self, printer: print::Printer) -> Result<print::Outcome, String> {
        let n = self.sheets.len();
        let draw = |i: usize| {
            show_progress(format!("Blatt {} von {n} – bitte warten", i + 1));
            self.draw(i)
        };
        // Find missing photos before the printer gets anything: draw all sheets
        // first, or if that is too much to hold, at least open every photo once.
        let mut ready = Vec::new();
        if n <= DRAW_AHEAD {
            for i in 0..n {
                ready.push(draw(i)?);
            }
        } else {
            for (k, &id) in self.paths.keys().enumerate() {
                show_progress(format!("Foto {} von {} wird geprüft", k + 1, self.paths.len()));
                self.load(id)?;
            }
        }
        printer.print(n, &mut |i| match ready.get(i) {
            Some(img) => Ok(img.clone()),
            None => draw(i),
        })
    }
}

fn show_progress(text: String) {
    let _ = slint::invoke_from_event_loop(move || {
        deliver(Box::new(move |app| {
            if app.printing.is_some() {
                app.printing = Some(text.clone());
                if let Some(ui) = app.ui.upgrade() {
                    ui.set_check_sub(text.into());
                }
            }
        }))
    });
}

fn start_print(app: &mut App) {
    let sheets = app.current_sheets();
    let Some(setup) = app.check.setup.clone().filter(|_| !sheets.is_empty()) else { return };
    let choice = app.choice();
    let paths = sheets.iter().flat_map(|s| &s.slots).map(|s| (s.photo, app.photos[s.photo].path.clone())).collect();
    let numbers = if app.repeating() {
        HashMap::new()
    } else {
        app.selection.iter().enumerate().map(|(n, &id)| (id, n + 1)).collect()
    };
    let job = PrintJob { sheets, paths, numbers, color: choice.color };
    app.printing = Some("Einen Moment …".into());
    app.set_status("", false);
    app.refresh();
    std::thread::spawn(move || {
        // Whatever happens in there, the print button must unlock again.
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| job.run(setup.printer(choice))))
            .unwrap_or_else(|_| Err("Etwas ist schiefgegangen.".into()));
        let _ = slint::invoke_from_event_loop(move || print_done(result));
    });
}

fn print_done(result: Result<print::Outcome, String>) {
    let sent = matches!(result, Ok(print::Outcome::Queued | print::Outcome::Saved(_)));
    let (status, is_error) = match result {
        Ok(print::Outcome::Queued) => (
            "An den Drucker geschickt. Nicht nochmal drücken.\nKommt nichts? Ist der Drucker eingeschaltet?".into(),
            false,
        ),
        Ok(print::Outcome::Cancelled) => ("Es wurde nichts gedruckt.".into(), false),
        Ok(print::Outcome::Saved(dir)) => {
            (format!("Kein Drucker hier – als Bild gespeichert in {}", dir.display()), false)
        }
        Err(e) => (format!("Das Drucken hat nicht geklappt.\n{e}"), true),
    };
    deliver(Box::new(move |app| {
        app.printing = None;
        app.set_status(status, is_error);
        if sent {
            app.check.open = false;
        }
        app.refresh();
        app.clicks.new_screen(Instant::now());
    }));
}

fn main() -> Result<(), slint::PlatformError> {
    let ui = AppWindow::new()?;

    let home = dirs::picture_dir().or_else(dirs::home_dir).unwrap_or_default();
    let entries = Rc::new(VecModel::<Entry>::default());
    ui.set_entries(entries.clone().into());
    let sheet_views = Rc::new(VecModel::<SheetView>::default());
    ui.set_sheets(sheet_views.clone().into());

    APP.with(|a| {
        *a.borrow_mut() = Some(App {
            ui: ui.as_weak(),
            photos: vec![],
            by_path: HashMap::new(),
            home: home.clone(),
            dir: home.clone(),
            history: vec![],
            rows: vec![],
            row_of_photo: HashMap::new(),
            entries,
            peeks: HashMap::new(),
            sheet_views,
            generation: Arc::new(AtomicU64::new(0)),
            selection: vec![],
            undo: None,
            folder_note: String::new(),
            mode: None,
            per_sheet: PerSheet::Auto,
            equal_size: false,
            collage_orientation: Orientation::Portrait,
            repeat_mode: false,
            repeat_photo: None,
            repeat_count: REPEAT_DEFAULT,
            clicks: ClickGuard::default(),
            check: Check::default(),
            picking: false,
            printing: None,
            status: String::new(),
            status_is_error: false,
        })
    });

    ui.on_choose_mode(|m| {
        on_click(Target::Mode, move |app| app.set_mode(Some(if m == 2 { Mode::Collage } else { Mode::Cut })))
    });
    ui.on_leave_mode(|| on_click(Target::LeaveMode, |app| app.set_mode(None)));
    ui.on_open_entry(|r| on_click(Target::Tile(r as usize), move |app| app.open_row(r as usize)));
    ui.on_go_back(|| {
        on_click(Target::Back, |app| {
            if let Some(dir) = app.history.pop() {
                app.set_status("", false);
                app.open_dir(dir, false);
                app.clicks.new_screen(Instant::now());
            }
        })
    });
    ui.on_pick_folder(pick_folder);
    ui.on_set_per_sheet(|v| {
        on_click(Target::PerSheet(v), move |app| {
            app.change(|app| match (app.repeating(), v) {
                (true, v) => app.repeat_count = v.max(1) as u32,
                (false, 0) => app.per_sheet = PerSheet::Auto,
                (false, v) => app.per_sheet = PerSheet::Fixed(v as u32),
            })
        })
    });
    ui.on_toggle_repeat(|| {
        on_click(Target::Repeat, |app| {
            app.change(|app| {
                app.repeat_mode = !app.repeat_mode;
                app.repeat_photo = if app.repeat_mode { app.selection.first().copied() } else { None };
            });
            // The buttons below moved.
            app.clicks.new_screen(Instant::now());
        })
    });
    ui.on_toggle_equal_size(|| {
        on_click(Target::EqualSize, |app| app.change(|app| app.equal_size = !app.equal_size))
    });
    ui.on_set_landscape(|land| {
        on_click(Target::Landscape(land), move |app| {
            app.change(|app| {
                app.collage_orientation = if land { Orientation::Landscape } else { Orientation::Portrait }
            })
        })
    });
    ui.on_clear(|| {
        on_click(Target::Clear, |app| {
            app.change(|app| app.undo = Some(std::mem::take(&mut app.selection)));
            // "Rückgängig" now sits where this button was.
            app.clicks.new_screen(Instant::now());
        })
    });
    ui.on_undo(|| {
        on_click(Target::Undo, |app| {
            app.change(|app| {
                if let Some(before) = app.undo.take() {
                    app.selection = before;
                }
            });
            app.clicks.new_screen(Instant::now());
        })
    });
    ui.on_photo_at(|sheet, x, y| {
        with_app(|app| {
            let photo = arrange::photo_at(&app.current_sheets(), app.point(sheet, x, y))?;
            Some(Dragged { photo: photo as i32, picture: app.photos[photo].thumb_img.clone().unwrap_or_default() })
        })
        .flatten()
        .unwrap_or(Dragged { photo: -1, ..Default::default() })
    });
    ui.on_photo_dropped(|photo, sheet, x, y| {
        deliver(Box::new(move |app| app.photo_dropped(photo as usize, app.point(sheet, x, y))))
    });
    ui.on_take_out(|photo| on_click(Target::TakeOut(photo), move |app| app.take_out(photo as usize)));
    ui.on_print(|| on_click(Target::Print, App::open_check));
    ui.on_leave_check(|| on_check_click(Target::LeaveCheck, App::close_check));
    ui.on_choose_printer(|i| {
        on_check_click(Target::PrinterName(i as usize), move |app| {
            if let Some(name) = app.check.printers.get(i as usize).cloned()
                && (name != app.check.chosen || app.check.setup.is_none())
            {
                app.choose_printer(name);
            }
        })
    });
    ui.on_set_color(|color| {
        on_check_click(Target::Color(color), move |app| app.change(|app| app.check.grey = !color))
    });
    ui.on_change_copies(|more| {
        on_check_click(Target::Copies(more), move |app| {
            app.change(|app| {
                let n = app.check.copies;
                app.check.copies = if more { n + 1 } else { n - 1 }.clamp(1, MAX_COPIES);
            })
        })
    });
    ui.on_paper_settings(|| on_check_click(Target::PaperSettings, App::open_paper_settings));
    ui.on_print_now(|| on_check_click(Target::PrintNow, start_print));
    ui.window().on_close_requested(|| {
        // Closing now would cut the print job off in the middle.
        let printing = with_app(|app| app.printing.is_some()).unwrap_or(false);
        if printing {
            deliver(Box::new(|app| {
                app.set_status("Bitte noch einen Moment, es wird gerade gedruckt.", false);
                app.refresh();
            }));
            slint::CloseRequestResponse::KeepWindowShown
        } else {
            slint::CloseRequestResponse::HideWindow
        }
    });

    deliver(Box::new(move |app| app.open_dir(home, false)));
    maximize_once_shown(ui.as_weak());
    watch_file_drops(&ui);
    #[cfg(any(debug_assertions, feature = "dev-script"))]
    dev_script(&ui);
    ui.run()
}

/// Dev aid, only in debug builds or with the `dev-script` feature: click through the app and save screenshots.
///
/// `OMA_SCRIPT="size 1280 640; click 400 300; double 100 200; shot /tmp/a.png"`
/// Coordinates are logical pixels. Steps run 700 ms apart, then the app quits.
/// Clicks go through the real window input, so they test what a mouse would do.
#[cfg(any(debug_assertions, feature = "dev-script"))]
fn dev_script(ui: &AppWindow) {
    use slint::platform::{PointerEventButton, WindowEvent};

    fn click(ui: &AppWindow, x: f32, y: f32) {
        let position = slint::LogicalPosition::new(x, y);
        let button = PointerEventButton::Left;
        ui.window().dispatch_event(WindowEvent::PointerMoved { position });
        ui.window().dispatch_event(WindowEvent::PointerPressed { position, button });
        ui.window().dispatch_event(WindowEvent::PointerReleased { position, button });
    }

    fn drag(ui: &AppWindow, from: (f32, f32), to: (f32, f32), release: bool) {
        let button = PointerEventButton::Left;
        let at = |t: f32| slint::LogicalPosition::new(from.0 + (to.0 - from.0) * t, from.1 + (to.1 - from.1) * t);
        ui.window().dispatch_event(WindowEvent::PointerMoved { position: at(0.0) });
        ui.window().dispatch_event(WindowEvent::PointerPressed { position: at(0.0), button });
        for i in 1..=10 {
            ui.window().dispatch_event(WindowEvent::PointerMoved { position: at(i as f32 / 10.0) });
        }
        if release {
            ui.window().dispatch_event(WindowEvent::PointerReleased { position: at(1.0), button });
        }
    }

    fn step(weak: slint::Weak<AppWindow>, mut steps: std::collections::VecDeque<String>) {
        slint::Timer::single_shot(Duration::from_millis(700), move || {
            let Some(ui) = weak.upgrade() else { return };
            let Some(line) = steps.pop_front() else {
                let _ = slint::quit_event_loop();
                return;
            };
            let words: Vec<&str> = line.split_whitespace().collect();
            let num = |i: usize| words[i].parse::<f32>().unwrap();
            match words.first().copied() {
                Some("size") => {
                    ui.window().set_maximized(false);
                    ui.window().set_size(slint::LogicalSize::new(num(1), num(2)));
                }
                Some("click") => click(&ui, num(1), num(2)),
                // Impatient clicks that piled up while the window was frozen.
                Some("burst") => (0..6).for_each(|_| click(&ui, num(1), num(2))),
                Some("double") => {
                    let (x, y, weak) = (num(1), num(2), weak.clone());
                    click(&ui, x, y);
                    slint::Timer::single_shot(Duration::from_millis(180), move || {
                        if let Some(ui) = weak.upgrade() {
                            click(&ui, x, y);
                        }
                    });
                }
                // `hold` leaves the button pressed, to look at the drag itself.
                Some(how @ ("drag" | "hold")) => drag(&ui, (num(1), num(2)), (num(3), num(4)), how == "drag"),
                Some("release") => ui.window().dispatch_event(WindowEvent::PointerReleased {
                    position: slint::LogicalPosition::new(num(1), num(2)),
                    button: PointerEventButton::Left,
                }),
                Some("drop") => words[1..].iter().for_each(|p| file_dropped(p.into())),
                Some("delete") => std::fs::remove_file(words[1..].join(" ")).unwrap(),
                Some("shot") => {
                    let buf = ui.window().take_snapshot().unwrap();
                    let (w, h) = (buf.width(), buf.height());
                    RgbaImage::from_raw(w, h, buf.as_bytes().to_vec()).unwrap().save(words[1]).unwrap();
                }
                // The message Windows shows after printing.
                Some("queued") => print_done(Ok(print::Outcome::Queued)),
                Some("wait") | None => {}
                Some(other) => panic!("unknown step {other}"),
            }
            step(weak, steps);
        });
    }

    if let Ok(script) = std::env::var("OMA_SCRIPT") {
        step(ui.as_weak(), script.split(';').map(|s| s.trim().to_string()).collect());
    }
}
