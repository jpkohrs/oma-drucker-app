//! Sending finished sheets to the printer.
//!
//! Windows: the classic Windows print dialog, then each sheet is drawn as one
//! 300 dpi bitmap with GDI. Elsewhere (developing on a Mac): sheets are saved as
//! PNGs on the Desktop so the output can still be checked.
//!
//! Two steps, because drawing the sheets takes a while: `ask` shows the dialog
//! and belongs on the UI thread, `Printer::print` belongs on a worker thread.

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

pub use imp::{Printer, ask};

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

    pub struct Printer;

    pub fn ask(_orientation: Orientation) -> Result<Option<Printer>, String> {
        Ok(Some(Printer))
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
            for i in 0..sheets {
                let path = dir.join(format!("Oma-Drucker Blatt {}.png", i + 1));
                render(i)?.save(&path).map_err(|e| format!("{}: {e}", path.display()))?;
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
    use windows::Win32::Foundation::{ERROR_CANCELLED, GetLastError, GlobalFree, HGLOBAL};
    use windows::Win32::Graphics::Gdi::*;
    use windows::Win32::Storage::Xps::{AbortDoc, DOCINFOW, EndDoc, EndPage, StartDocW, StartPage};
    use windows::Win32::System::Memory::{GlobalLock, GlobalUnlock};
    use windows::Win32::UI::Controls::Dialogs::*;
    use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
    use windows::core::{PCWSTR, w};

    /// The printer and settings chosen in the dialog. The drawing surface itself
    /// is created by `print`, so that one thread owns it from start to end.
    pub struct Printer {
        devmode: HGLOBAL,
        devnames: HGLOBAL,
        copies: u32,
        orientation: Orientation,
    }

    // SAFETY: both handles are process-wide memory blocks owned by this value alone.
    unsafe impl Send for Printer {}

    impl Drop for Printer {
        fn drop(&mut self) {
            for h in [self.devmode, self.devnames] {
                if !h.is_invalid() {
                    let _ = unsafe { GlobalFree(Some(h)) };
                }
            }
        }
    }

    pub fn ask(orientation: Orientation) -> Result<Option<Printer>, String> {
        unsafe {
            let mut pd = PRINTDLGEXW {
                lStructSize: size_of::<PRINTDLGEXW>() as u32,
                hwndOwner: GetForegroundWindow(),
                Flags: PD_NOPAGENUMS | PD_NOSELECTION | PD_NOCURRENTPAGE | PD_USEDEVMODECOPIESANDCOLLATE,
                nCopies: 1,
                nStartPage: START_PAGE_GENERAL,
                ..Default::default()
            };
            PrintDlgExW(&mut pd).map_err(|e| format!("Das Druckfenster ging nicht auf. ({e})"))?;
            let printer = Printer {
                devmode: pd.hDevMode,
                devnames: pd.hDevNames,
                copies: pd.nCopies.max(1),
                orientation,
            };
            Ok((pd.dwResultAction == PD_RESULT_PRINT).then_some(printer))
        }
    }

    impl Printer {
        pub fn print(self, sheets: usize, render: Render) -> Result<Outcome, String> {
            unsafe {
                let hdc = self.open()?;
                let result = self.job(hdc, sheets, render);
                let _ = DeleteDC(hdc);
                result
            }
        }

        /// Open the chosen printer, asking for portrait/landscape paper. If the
        /// driver ignores that, `draw` turns the bitmap instead.
        unsafe fn open(&self) -> Result<HDC, String> {
            unsafe {
                let names = GlobalLock(self.devnames) as *const DEVNAMES;
                if names.is_null() {
                    return Err("Kein Drucker gefunden.".into());
                }
                let device = PCWSTR((names as *const u16).add((*names).wDeviceOffset as usize));

                let mode = if self.devmode.is_invalid() {
                    std::ptr::null_mut()
                } else {
                    GlobalLock(self.devmode) as *mut DEVMODEW
                };
                if !mode.is_null() {
                    (*mode).dmFields |= DM_ORIENTATION;
                    (*mode).Anonymous1.Anonymous1.dmOrientation = match self.orientation {
                        Orientation::Portrait => DMORIENT_PORTRAIT,
                        Orientation::Landscape => DMORIENT_LANDSCAPE,
                    } as i16;
                }
                let hdc = CreateDCW(
                    w!("WINSPOOL"),
                    device,
                    PCWSTR::null(),
                    (!mode.is_null()).then_some(mode as *const DEVMODEW),
                );
                if !mode.is_null() {
                    let _ = GlobalUnlock(self.devmode);
                }
                let _ = GlobalUnlock(self.devnames);
                if hdc.is_invalid() {
                    return Err("Der Drucker antwortet nicht. Ist er eingeschaltet?".into());
                }
                Ok(hdc)
            }
        }

        unsafe fn job(&self, hdc: HDC, sheets: usize, render: Render) -> Result<Outcome, String> {
            unsafe {
                let doc = DOCINFOW {
                    cbSize: size_of::<DOCINFOW>() as i32,
                    lpszDocName: w!("Fotos"),
                    ..Default::default()
                };
                if StartDocW(hdc, &doc) <= 0 {
                    // "Print to PDF" asks for a file name here; closing that is not an error.
                    if GetLastError() == ERROR_CANCELLED {
                        return Ok(Outcome::Cancelled);
                    }
                    return Err("Der Drucker hat den Auftrag nicht angenommen.".into());
                }
                for _ in 0..self.copies {
                    for i in 0..sheets {
                        let img = match render(i) {
                            Ok(img) => img,
                            Err(e) => {
                                AbortDoc(hdc);
                                return Err(e);
                            }
                        };
                        if !(StartPage(hdc) > 0 && draw(hdc, &img, self.orientation) && EndPage(hdc) > 0) {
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
}
