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
    // Declare Windows 10 support so child layered windows (the input shield
    // over Office previews) use the modern behaviour instead of the legacy
    // rejection path.
    resource.set_manifest(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1">
    <application>
      <supportedOS Id="{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}"/>
    </application>
  </compatibility>
</assembly>"#,
    );

    // A missing resource compiler should not break the build; the program works
    // without an icon, it just looks unfinished.
    if let Err(error) = resource.compile() {
        println!("cargo:warning=图标资源没有嵌入：{error}");
    }
}
