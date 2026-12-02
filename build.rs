fn main() {
    // Windows 将 ICO 编译进 EXE，图像内容变化时必须重建原生资源。
    println!("cargo:rerun-if-changed=assets/icon.ico");
    println!("cargo:rerun-if-changed=assets/txt-icon.ico");
    // Tauri 将应用主图标写入资源编号 32512；文档图标使用更高编号 32513，避免取代 EXE 默认图标。
    let attributes = tauri_build::Attributes::new().windows_attributes(
        tauri_build::WindowsAttributes::new()
            .append_rc_content(r#"32513 ICON "assets/txt-icon.ico""#),
    );
    tauri_build::try_build(attributes).expect("failed to run tauri-build");
}
