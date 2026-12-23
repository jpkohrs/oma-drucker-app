<img src="assets/icon.svg" width="64" height="64" alt="">

# oma-drucker

Fotos auswählen, als Collage auf ein A4-Blatt legen, drucken. Ohne Werbung, ohne Konto.
Built for one grandma on Windows 11; developed on macOS.

Rust + [Slint](https://slint.dev). The app opens with one question:

- **Fotos zum Ausschneiden**: equal spots (automatic or 1/2/4/6/9 per sheet), photos
  turned when that makes them clearly bigger, or one photo several times.
- **Fertige Collage**: portrait or landscape paper, every photo upright and in its own
  shape, arranged in rows or columns to fill the page.

Photos come in by clicking them, dragging them onto the sheet, or dropping files from
Explorer anywhere on the window. On the sheet, dragging swaps two photos and × removes one.
"Drucken" opens our own check screen (preview in color or grey, printer, copies) instead of
the Windows print dialog, which has no preview for desktop programs like this one.

## Layout

| File | What |
|---|---|
| `src/layout.rs` | Pure: photos + settings → sheets, both kinds of layout (unit-tested) |
| `src/arrange.rs` | Pure: what a drop on the sheet does to the order (unit-tested) |
| `src/render.rs` | Draws a sheet to a bitmap, same code for preview (100 dpi) and paper (300 dpi) |
| `src/print.rs` | Windows: printer list, driver settings, GDI output. Elsewhere: saves PNGs to the Desktop |
| `src/photos.rs` | List one folder (subfolders A–Z, photos newest first), decode with EXIF orientation |
| `src/clicks.rs` | Makes a double-click count as one click |
| `src/main.rs` | App state, background loading, print thread |
| `ui/app.slint` | The screens |

`prototype/` is the throwaway HTML the work screen started from.

## Develop

```sh
cargo run            # on macOS "Drucken" writes PNGs to the Desktop
cargo test
cargo check --target x86_64-pc-windows-msvc   # type-check the Windows print code
```

Debug builds can be clicked through by script (see `dev_script` in `src/main.rs`):
`OMA_SCRIPT="size 1280 640; click 400 300; wait; shot /tmp/a.png" cargo run`.
`OMA_PRINT_DIR=/tmp` saves the "printed" sheets there instead of on the Desktop,
`OMA_FAKE_PRINTERS="Epson|Laser"` fills the printer list.

On every push GitHub runs the tests on Windows (including real prints into PDF files), clicks
through the app there (`.github/smoke.ps1`) and keeps the screenshots as `windows-smoke`.

## Windows build

`cargo build --release` on Windows, or push and take the `oma-drucker-windows`
artifact from the `windows-build` GitHub Action. The `.exe` is standalone
(static CRT) but unsigned: SmartScreen warns once, and if Smart App Control is on,
Windows blocks it completely.
