//! Sending finished sheets to the printer.
//!
//! There is no Windows print dialog: it shows no preview for programs like this
//! one, and does not say whether the print will be in color. Our own check
//! screen does both, and needs from here: the list of `printers`, a `Setup` for
//! the chosen one, and `Printer::print`.
//!
//! Windows: each sheet is drawn as one 300 dpi bitmap with GDI. Elsewhere
//! (developing on a Mac): sheets are saved as PNGs on the Desktop.
//!
//! Everything here can take seconds (a printer in the Wi-Fi may be asleep), so
//! nothing here belongs on the UI thread.

use image::RgbaImage;

use crate::layout::{MARGIN_MM, Orientation, Size};

#[allow(dead_code)] // Windows builds print, others save
#[derive(Debug, PartialEq)]
pub enum Outcome {
    /// Windows accepted the job. That is all we know: with the printer switched
    /// off it simply waits in the queue.
    Queued,
    Cancelled,
    Saved(std::path::PathBuf),
}

/// Draws sheet `i`. An error stops the job instead of printing a gap.
pub type Render<'a> = &'a mut dyn FnMut(usize) -> Result<RgbaImage, String>;

/// The installed printers, and which of them Windows uses by default.
pub struct Found {
    pub names: Vec<String>,
    pub default: String,
}

/// What was chosen on the check screen.
#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Clone, Copy)]
pub struct Choice {
    pub orientation: Orientation,
    pub color: bool,
    pub copies: u32,
}

pub use imp::{Printer, Setup, printers};

/// Entries Windows adds that no paper ever comes out of. "Print to PDF" stays: it is
/// useful for trying things out.
#[cfg_attr(not(windows), allow(dead_code))]
fn is_paper_printer(name: &str) -> bool {
    let n = name.to_lowercase();
    !(n == "fax" || n.contains("onenote") || n.contains("xps document writer"))
}

/// What the printer driver tells us about the paper, in printer dots.
#[cfg_attr(not(windows), allow(dead_code))]
struct Paper {
    dpi: (f32, f32),
    whole: (f32, f32),
    /// Top left corner of the area the printer can reach, and its size.
    reach_from: (f32, f32),
    reach: (f32, f32),
}

/// Where to draw a sheet: (x, y, w, h) in dots, relative to the reachable area.
/// True size and centered on the paper; smaller only if the paper is smaller
/// than A4 or the printer cannot reach as far out as our margin.
#[cfg_attr(not(windows), allow(dead_code))]
fn on_paper(sheet: Size, p: &Paper) -> (f32, f32, f32, f32) {
    let axis_scale = |mm: f32, dpi: f32, whole: f32, from: f32, reach: f32| {
        let dots = mm / 25.4 * dpi;
        let content_half = dots / 2.0 - MARGIN_MM / 25.4 * dpi;
        let reach_half = (whole / 2.0 - from).min(from + reach - whole / 2.0);
        (whole / dots).min(reach_half / content_half).min(1.0)
    };
    let scale = axis_scale(sheet.w, p.dpi.0, p.whole.0, p.reach_from.0, p.reach.0)
        .min(axis_scale(sheet.h, p.dpi.1, p.whole.1, p.reach_from.1, p.reach.1));
    let (w, h) = (sheet.w / 25.4 * p.dpi.0 * scale, sheet.h / 25.4 * p.dpi.1 * scale);
    ((p.whole.0 - w) / 2.0 - p.reach_from.0, (p.whole.1 - h) / 2.0 - p.reach_from.1, w, h)
}

#[cfg(not(windows))]
mod imp {
    use super::*;

    /// OMA_FAKE_PRINTERS="A|B": pretend these exist and are slow to answer.
    pub fn printers() -> Result<Found, String> {
        let names: Vec<String> = match std::env::var("OMA_FAKE_PRINTERS") {
            Ok(list) => {
                std::thread::sleep(std::time::Duration::from_secs(1));
                list.split('|').filter(|n| !n.is_empty()).map(String::from).collect()
            }
            Err(_) => vec!["Als Bild speichern".into()],
        };
        Ok(Found { default: names.first().cloned().unwrap_or_default(), names })
    }

    #[derive(Clone)]
    pub struct Setup {
        pub can_color: bool,
    }

    impl Setup {
        pub fn load(name: &str) -> Result<Setup, String> {
            Ok(Setup { can_color: !name.contains("Laser") })
        }

        pub fn edit(&self, _choice: Choice, _owner: isize) -> Result<Option<(Setup, bool)>, String> {
            Ok(None)
        }

        pub fn printer(self, choice: Choice) -> Printer {
            Printer { copies: choice.copies }
        }
    }

    pub struct Printer {
        copies: u32,
    }

    impl Printer {
        pub fn print(self, sheets: usize, render: Render) -> Result<Outcome, String> {
            // OMA_PRINT_DIR: save there and do not open the result (for testing).
            let test_dir = std::env::var_os("OMA_PRINT_DIR").map(std::path::PathBuf::from);
            let dir = test_dir
                .clone()
                .or_else(dirs::desktop_dir)
                .or_else(dirs::home_dir)
                .unwrap_or_else(|| ".".into());
            for i in 0..sheets * self.copies as usize {
                let path = dir.join(format!("Oma-Drucker Blatt {}.png", i + 1));
                render(i % sheets)?.save(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            }
            #[cfg(target_os = "macos")]
            if test_dir.is_none() {
                let _ = std::process::Command::new("open").arg(dir.join("Oma-Drucker Blatt 1.png")).spawn();
            }
            Ok(Outcome::Saved(dir))
        }
    }
}

#[cfg(windows)]
mod imp {
    use super::*;
    use crate::layout::sheet_size;
    use std::mem::size_of;
    use windows::Win32::Foundation::{ERROR_CANCELLED, GetLastError, HWND};
    use windows::Win32::Graphics::Gdi::*;
    use windows::Win32::Graphics::Printing::*;
    use windows::Win32::Storage::Xps::{
        AbortDoc, DC_COLORDEVICE, DOCINFOW, DeviceCapabilitiesW, EndDoc, EndPage, StartDocW, StartPage,
    };
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
    use windows::Win32::UI::WindowsAndMessaging::IDOK;
    use windows::core::{HSTRING, PCWSTR, PWSTR, w};

    const NO_ANSWER: &str = "Der Drucker antwortet nicht. Ist er eingeschaltet?";

    pub fn printers() -> Result<Found, String> {
        let default = default_printer();
        let mut names = installed().map_err(|e| format!("Windows findet keine Drucker. ({e})"))?;
        names.retain(|n| *n == default || is_paper_printer(n));
        // The usual printer on top, the rest as Windows lists them.
        names.sort_by_key(|n| *n != default);
        Ok(Found { names, default })
    }

    fn installed() -> windows::core::Result<Vec<String>> {
        unsafe {
            let flags = PRINTER_ENUM_LOCAL | PRINTER_ENUM_CONNECTIONS;
            let (mut bytes, mut count) = (0, 0);
            // First call: only tells the size, and "fails" doing so.
            let asked = EnumPrintersW(flags, PCWSTR::null(), 4, None, &mut bytes, &mut count);
            if bytes == 0 {
                return asked.map(|_| vec![]);
            }
            // u64 instead of u8: the buffer starts with structs holding pointers.
            let mut buf = vec![0u64; (bytes as usize).div_ceil(8)];
            let (_, raw, _) = buf.align_to_mut::<u8>();
            EnumPrintersW(flags, PCWSTR::null(), 4, Some(raw), &mut bytes, &mut count)?;
            let infos = std::slice::from_raw_parts(buf.as_ptr().cast::<PRINTER_INFO_4W>(), count as usize);
            Ok(infos.iter().filter_map(|i| i.pPrinterName.to_string().ok()).collect())
        }
    }

    fn default_printer() -> String {
        unsafe {
            let mut len = 0;
            let _ = GetDefaultPrinterW(None, &mut len);
            let mut buf = vec![0u16; len as usize + 1];
            len = buf.len() as u32;
            if !GetDefaultPrinterW(Some(PWSTR(buf.as_mut_ptr())), &mut len).as_bool() {
                return String::new();
            }
            PWSTR(buf.as_mut_ptr()).to_string().unwrap_or_default()
        }
    }

    /// One printer with all its settings (paper type, quality, ...), as its driver keeps them.
    #[derive(Clone)]
    pub struct Setup {
        name: HSTRING,
        /// A DEVMODEW followed by the driver's own data; u64 for the alignment.
        devmode: Vec<u64>,
        pub can_color: bool,
    }

    impl Setup {
        /// Starts from the printer's Windows settings, but always with A4 and color.
        pub fn load(name: &str) -> Result<Setup, String> {
            let name = HSTRING::from(name);
            let device = unsafe { DeviceCapabilitiesW(&name, PCWSTR::null(), DC_COLORDEVICE, None, None) };
            let mut setup = Setup { name, devmode: vec![], can_color: true };
            setup.driver(None, DM_OUT_BUFFER, false)?;
            let mode = setup.mode();
            mode.dmFields |= DM_PAPERSIZE;
            mode.dmFields &= !(DM_PAPERLENGTH | DM_PAPERWIDTH | DM_FORMNAME);
            mode.Anonymous1.Anonymous1.dmPaperSize = DMPAPER_A4 as i16;
            setup.apply(Choice { orientation: Orientation::Portrait, color: true, copies: 1 })?;
            // -1 = the driver does not say.
            setup.can_color = device != 0 && !setup.is_grey();
            Ok(setup)
        }

        /// The driver's own window, for paper type and quality. Returns the new
        /// settings and whether they are in color; `None` if she closed it.
        pub fn edit(&self, choice: Choice, owner: isize) -> Result<Option<(Setup, bool)>, String> {
            let mut setup = self.clone();
            setup.apply(choice)?;
            // Driver windows are ordinary old Windows code and may expect COM.
            let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
            let answer = setup.driver(Some(HWND(owner as *mut _)), DM_IN_BUFFER | DM_IN_PROMPT | DM_OUT_BUFFER, true);
            if com.is_ok() {
                unsafe { CoUninitialize() };
            }
            if answer? != IDOK.0 {
                return Ok(None);
            }
            let color = !setup.is_grey();
            setup.can_color |= color;
            Ok(Some((setup, color)))
        }

        pub fn printer(self, choice: Choice) -> Printer {
            Printer { setup: self, choice, file: None }
        }

        fn mode(&mut self) -> &mut DEVMODEW {
            // SAFETY: `driver` made the buffer at least this large, and u64 aligns it.
            unsafe { &mut *self.devmode.as_mut_ptr().cast() }
        }

        fn is_grey(&mut self) -> bool {
            let mode = self.mode();
            mode.dmFields.contains(DM_COLOR) && mode.dmColor == DMCOLOR_MONOCHROME
        }

        /// Put `choice` into the settings and let the driver carry it over into its own data.
        fn apply(&mut self, choice: Choice) -> Result<(), String> {
            let mode = self.mode();
            mode.dmFields |= DM_ORIENTATION | DM_COLOR | DM_COPIES;
            mode.dmColor = if choice.color { DMCOLOR_COLOR } else { DMCOLOR_MONOCHROME };
            mode.Anonymous1.Anonymous1.dmOrientation = match choice.orientation {
                Orientation::Portrait => DMORIENT_PORTRAIT,
                Orientation::Landscape => DMORIENT_LANDSCAPE,
            } as i16;
            // `job` repeats the sheets itself.
            mode.Anonymous1.Anonymous1.dmCopies = 1;
            self.driver(None, DM_IN_BUFFER | DM_OUT_BUFFER, true).map(|_| ())
        }

        /// One call to the printer driver with our settings as input and/or output.
        fn driver(&mut self, owner: Option<HWND>, what: DEVMODE_FIELD_FLAGS, input: bool) -> Result<i32, String> {
            unsafe {
                let mut printer = PRINTER_HANDLE::default();
                OpenPrinterW(&self.name, &mut printer, None).map_err(|e| format!("{NO_ANSWER} ({e})"))?;
                let size = DocumentPropertiesW(None, printer, &self.name, None, None, 0);
                let answer = if size <= 0 {
                    -1
                } else {
                    let words = (size as usize).max(size_of::<DEVMODEW>()).div_ceil(8);
                    let mut out = vec![0u64; words.max(self.devmode.len())];
                    let from = input.then_some(self.devmode.as_ptr().cast::<DEVMODEW>());
                    let answer =
                        DocumentPropertiesW(owner, printer, &self.name, Some(out.as_mut_ptr().cast()), from, what.0);
                    // Closing the driver's window leaves `out` empty.
                    if answer == IDOK.0 {
                        self.devmode = out;
                    }
                    answer
                };
                let _ = ClosePrinter(printer);
                if answer < 0 { Err(NO_ANSWER.into()) } else { Ok(answer) }
            }
        }
    }

    pub struct Printer {
        setup: Setup,
        choice: Choice,
        /// Print into this file instead of on paper (tests).
        file: Option<HSTRING>,
    }

    impl Printer {
        #[cfg(test)]
        pub fn into_file(mut self, path: &std::path::Path) -> Printer {
            self.file = Some(HSTRING::from(path));
            self
        }

        pub fn print(mut self, sheets: usize, render: Render) -> Result<Outcome, String> {
            self.setup.apply(self.choice)?;
            // Never print something else than the check screen showed.
            if self.choice.color && self.setup.is_grey() {
                return Err("Der Drucker ist auf Schwarz-Weiß gestellt.".into());
            }
            unsafe {
                // If the driver ignores the orientation, `draw` turns the bitmap instead.
                let mode: *const DEVMODEW = self.setup.mode();
                let hdc = CreateDCW(w!("WINSPOOL"), &self.setup.name, PCWSTR::null(), Some(mode));
                if hdc.is_invalid() {
                    return Err(NO_ANSWER.into());
                }
                let result = self.job(hdc, sheets, render);
                let _ = DeleteDC(hdc);
                result
            }
        }

        unsafe fn job(&self, hdc: HDC, sheets: usize, render: Render) -> Result<Outcome, String> {
            unsafe {
                let doc = DOCINFOW {
                    cbSize: size_of::<DOCINFOW>() as i32,
                    lpszDocName: w!("Fotos"),
                    lpszOutput: self.file.as_ref().map_or(PCWSTR::null(), |f| PCWSTR(f.as_ptr())),
                    ..Default::default()
                };
                if StartDocW(hdc, &doc) <= 0 {
                    // "Print to PDF" asks for a file name here; closing that is not an error.
                    if GetLastError() == ERROR_CANCELLED {
                        return Ok(Outcome::Cancelled);
                    }
                    return Err("Der Drucker hat den Auftrag nicht angenommen.".into());
                }
                for _ in 0..self.choice.copies {
                    for i in 0..sheets {
                        let img = match render(i) {
                            Ok(img) => img,
                            Err(e) => {
                                AbortDoc(hdc);
                                return Err(e);
                            }
                        };
                        if !(StartPage(hdc) > 0 && draw(hdc, &img, self.choice.orientation) && EndPage(hdc) > 0) {
                            AbortDoc(hdc);
                            return Err(format!("Blatt {} konnte nicht gedruckt werden.", i + 1));
                        }
                    }
                }
                if EndDoc(hdc) <= 0 {
                    return Err("Der Drucker hat den Auftrag nicht angenommen.".into());
                }
                Ok(Outcome::Queued)
            }
        }
    }

    /// Draw one sheet bitmap on the current page.
    unsafe fn draw(hdc: HDC, img: &RgbaImage, o: Orientation) -> bool {
        unsafe {
            let cap = |i| GetDeviceCaps(Some(hdc), i) as f32;
            let paper = Paper {
                dpi: (cap(LOGPIXELSX), cap(LOGPIXELSY)),
                whole: (cap(PHYSICALWIDTH), cap(PHYSICALHEIGHT)),
                reach_from: (cap(PHYSICALOFFSETX), cap(PHYSICALOFFSETY)),
                reach: (cap(HORZRES), cap(VERTRES)),
            };

            // Driver ignored the orientation? Turn the sheet to match the paper.
            let mut sheet = sheet_size(o);
            let turned;
            let img = if (sheet.w > sheet.h) != (paper.whole.0 > paper.whole.1) {
                turned = image::imageops::rotate270(img);
                std::mem::swap(&mut sheet.w, &mut sheet.h);
                &turned
            } else {
                img
            };
            let (x, y, dw, dh) = on_paper(sheet, &paper);

            let (w, h) = img.dimensions();
            let mut bgra = img.as_raw().clone();
            for p in bgra.as_chunks_mut::<4>().0 {
                p.swap(0, 2);
            }
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w as i32,
                    biHeight: -(h as i32), // top-down rows
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            SetStretchBltMode(hdc, HALFTONE);
            let _ = SetBrushOrgEx(hdc, 0, 0, None);
            let lines = StretchDIBits(
                hdc,
                x.round() as i32,
                y.round() as i32,
                dw.round() as i32,
                dh.round() as i32,
                0,
                0,
                w as i32,
                h as i32,
                Some(bgra.as_ptr().cast()),
                &info,
                DIB_RGB_COLORS,
                SRCCOPY,
            );
            lines > 0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::A4_MM;

    /// A paper at 254 dpi (10 dots per mm) with unreachable edges, all in mm.
    fn paper(w: f32, h: f32, left: f32, top: f32, right: f32, bottom: f32) -> Paper {
        Paper {
            dpi: (254.0, 254.0),
            whole: (w * 10.0, h * 10.0),
            reach_from: (left * 10.0, top * 10.0),
            reach: ((w - left - right) * 10.0, (h - top - bottom) * 10.0),
        }
    }

    #[test]
    fn a4_prints_at_true_size() {
        let (x, y, w, h) = on_paper(A4_MM, &paper(210.0, 297.0, 4.0, 4.0, 4.0, 5.0));
        for (got, want) in [(x, -40.0), (y, -40.0), (w, 2100.0), (h, 2970.0)] {
            assert!((got - want).abs() < 0.1, "{got} instead of {want}");
        }
    }

    #[test]
    fn photos_stay_inside_what_the_printer_can_reach() {
        // Ink jets often leave a wide strip at the bottom; Letter is shorter than A4.
        for p in [paper(210.0, 297.0, 3.0, 3.0, 3.0, 14.0), paper(215.9, 279.4, 6.0, 6.0, 6.0, 12.0)] {
            let (x, y, w, h) = on_paper(A4_MM, &p);
            let m = MARGIN_MM / A4_MM.w * w; // our own margin after shrinking
            assert!(w < 2100.0 && w > 1900.0);
            assert!((w / h - A4_MM.aspect()).abs() < 0.001);
            assert!(x + m >= -0.1 && y + m >= -0.1);
            assert!(x + w - m <= p.reach.0 + 0.1 && y + h - m <= p.reach.1 + 0.1);
        }
    }

    #[test]
    fn printers_without_paper_are_left_out() {
        assert!(is_paper_printer("EPSON ET-2870 Series"));
        assert!(is_paper_printer("Microsoft Print to PDF"));
        for n in ["Fax", "OneNote (Desktop)", "Microsoft XPS Document Writer"] {
            assert!(!is_paper_printer(n), "{n}");
        }
    }

    /// Prints for real, into PDF files. OMA_PDF_DIR keeps them for looking at.
    #[cfg(windows)]
    #[test]
    fn windows_prints_both_ways_round_in_color_and_grey() {
        let pdf = "Microsoft Print to PDF";
        if !printers().unwrap().names.iter().any(|n| n == pdf) {
            eprintln!("skipped: no {pdf}");
            return;
        }
        let dir = std::env::var_os("OMA_PDF_DIR").map_or_else(std::env::temp_dir, Into::into);
        for (name, orientation, color, (w, h)) in [
            ("hoch-farbig", Orientation::Portrait, true, (2480, 3508)),
            ("quer-grau", Orientation::Landscape, false, (3508, 2480)),
        ] {
            let path = dir.join(format!("{name}.pdf"));
            let _ = std::fs::remove_file(&path);
            let printer = Setup::load(pdf).unwrap().printer(Choice { orientation, color, copies: 2 }).into_file(&path);
            let out = printer.print(1, &mut |_| {
                let mut img = RgbaImage::from_fn(w, h, |x, y| {
                    let edge = x < 95 || y < 95 || x >= w - 95 || y >= h - 95;
                    image::Rgba(match (edge, y < h / 2) {
                        (true, _) => [255, 255, 255, 255],
                        (_, true) => [30, 90, 200, 255],
                        _ => [220, 60, 30, 255],
                    })
                });
                if !color {
                    crate::render::to_grey(&mut img);
                }
                Ok(img)
            });
            assert_eq!(out.unwrap(), Outcome::Queued);
            // The PDF is written by the spooler, a little later.
            let written = (0..60).any(|_| {
                std::thread::sleep(std::time::Duration::from_millis(500));
                std::fs::metadata(&path).is_ok_and(|m| m.len() > 1000)
            });
            assert!(written, "{} is missing", path.display());
        }
    }
}
