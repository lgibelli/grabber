// The Windows executable's icon and version details (shown in Explorer and
// the taskbar). Nothing to do on other systems.
fn main() {
    println!("cargo:rerun-if-changed=packaging/icons/icon.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    // The resource compiler is Windows' own: a Mac or Linux cross-check skips it.
    if !cfg!(windows) {
        println!("cargo:warning=not on Windows: the executable gets no icon");
        return;
    }
    let mut res = winresource::WindowsResource::new();
    res.set_icon("packaging/icons/icon.ico");
    res.set("ProductName", "Grabber");
    res.set("FileDescription", "Grabber");
    res.compile().expect("couldn't add the icon to the executable");
}
