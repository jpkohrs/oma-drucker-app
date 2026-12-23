fn main() {
    slint_build::compile("ui/app.slint").expect("Slint UI failed to compile");

    // Icon for Explorer, desktop and taskbar. Needs Windows' own resource compiler.
    #[cfg(windows)]
    winresource::WindowsResource::new()
        .set_icon("assets/icon.ico")
        .compile()
        .expect("embedding the icon failed");
}
