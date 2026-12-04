use std::hash::{DefaultHasher, Hash, Hasher};

fn main() {
    if std::env::var_os("CARGO_FEATURE_CUSTOM_PROTOCOL").is_some() {
        // WebView2 shares its HTTP cache across launches of the same library.
        // Bind the entry URL to the content-hashed assets in this build.
        println!("cargo:rerun-if-changed=dist/index.html");
        let index = std::fs::read("dist/index.html").expect("build the UI before packaging QuanY");
        let mut revision = DefaultHasher::new();
        index.hash(&mut revision);
        println!(
            "cargo:rustc-env=QUANY_FRONTEND_ENTRY=index.html?build={:016x}",
            revision.finish()
        );
    }
    // Windows 将 ICO 编译进 EXE，图像内容变化时必须重建原生资源。
    println!("cargo:rerun-if-changed=assets/icon.ico");
    println!("cargo:rerun-if-changed=assets/txt-icon.ico");
    println!("cargo:rerun-if-changed=assets/md-icon.ico");
    // Keep Tauri’s application icon (32512) first, followed by the document icons.
    let attributes = tauri_build::Attributes::new().windows_attributes(
        tauri_build::WindowsAttributes::new().append_rc_content(
            r#"32513 ICON "assets/txt-icon.ico"
32514 ICON "assets/md-icon.ico""#,
        ),
    );
    tauri_build::try_build(attributes).expect("failed to run tauri-build");
}
