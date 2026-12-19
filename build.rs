// Embeds icon.ico into the .exe (Windows only) so the file shows the icon in Explorer.
fn main() {
    #[cfg(windows)]
    {
        let mut res = winres::WindowsResource::new();
        res.set_icon("icon.ico");
        res.compile().expect("failed to embed icon.ico");
    }
}
