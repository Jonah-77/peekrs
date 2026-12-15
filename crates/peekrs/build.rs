//! Embeds the application icon and version strings into the executable, so that
//! Explorer, the taskbar and the tray all show the same identity instead of a
//! generic blank page.

fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let mut resource = winresource::WindowsResource::new();
    resource.set_icon("../../assets/peekrs.ico");
    resource.set("ProductName", "peekrs");
    resource.set("FileDescription", "peekrs - space bar preview for Windows");
    resource.set("LegalCopyright", "Copyright (c) 2026 Jonah-77");

    // A missing resource compiler should not break the build; the program works
    // without an icon, it just looks unfinished.
    if let Err(error) = resource.compile() {
        println!("cargo:warning=图标资源没有嵌入：{error}");
    }
}
