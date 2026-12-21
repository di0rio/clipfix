fn main() {
    #[cfg(windows)]
    winresource::WindowsResource::new()
        .set_icon("icons/icon.ico")
        .compile()
        .expect("embed the app icon");
}
