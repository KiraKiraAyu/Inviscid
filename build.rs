use image::ExtendedColorType;
use image::codecs::ico::{IcoEncoder, IcoFrame};
use resvg::{tiny_skia, usvg};
use std::{env, fs, path::PathBuf};

fn escape_rc_string(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\"\"")
}

fn build_windows_rc(
    major: u16,
    minor: u16,
    patch: u16,
    pkg_version: &str,
    is_debug: bool,
) -> String {
    let file_flags = if is_debug { "0x1L" } else { "0x0L" };
    let version = escape_rc_string(pkg_version);
    format!(
        r#"1 ICON "inviscid.ico"

1 VERSIONINFO
FILEVERSION {major},{minor},{patch},0
PRODUCTVERSION {major},{minor},{patch},0
FILEFLAGSMASK 0x3fL
FILEFLAGS {file_flags}
FILEOS 0x40004L
FILETYPE 0x1L
FILESUBTYPE 0x0L
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "040904B0"
        BEGIN
            VALUE "CompanyName", "Lysastriel"
            VALUE "FileDescription", "Inviscid"
            VALUE "FileVersion", "{version}"
            VALUE "InternalName", "Inviscid"
            VALUE "LegalCopyright", "Copyright (C) Lysastriel"
            VALUE "OriginalFilename", "inviscid.exe"
            VALUE "ProductName", "Inviscid"
            VALUE "ProductVersion", "{version}"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x0409, 1200
    END
END
"#
    )
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let svg_path = "assets/images/Inviscid.svg";
    println!("cargo:rerun-if-changed={svg_path}");
    println!("cargo:rerun-if-env-changed=CARGO_PKG_VERSION");
    println!("cargo:rerun-if-env-changed=PROFILE");

    if env::var("CARGO_CFG_TARGET_OS")? != "windows" {
        return Ok(());
    }

    let out_dir = PathBuf::from(env::var_os("OUT_DIR").ok_or("Cargo did not set OUT_DIR")?);
    let tree = usvg::Tree::from_data(&fs::read(svg_path)?, &usvg::Options::default())?;
    let mut frames = Vec::new();

    for size in [16, 20, 24, 32, 40, 48, 64, 128, 256] {
        let mut pixmap = tiny_skia::Pixmap::new(size, size).ok_or("Cannot allocate icon pixmap")?;
        let scale = size as f32 / tree.size().width().max(tree.size().height());
        let transform = tiny_skia::Transform::from_row(
            scale,
            0.0,
            0.0,
            scale,
            (size as f32 - tree.size().width() * scale) / 2.0,
            (size as f32 - tree.size().height() * scale) / 2.0,
        );
        resvg::render(&tree, transform, &mut pixmap.as_mut());
        frames.push(IcoFrame::with_encoded(
            pixmap.encode_png()?,
            size,
            size,
            ExtendedColorType::Rgba8,
        )?);
    }

    IcoEncoder::new(fs::File::create(out_dir.join("inviscid.ico"))?).encode_images(&frames)?;
    let major: u16 = env::var("CARGO_PKG_VERSION_MAJOR")?.parse()?;
    let minor: u16 = env::var("CARGO_PKG_VERSION_MINOR")?.parse()?;
    let patch: u16 = env::var("CARGO_PKG_VERSION_PATCH")?.parse()?;
    let pkg_version = env::var("CARGO_PKG_VERSION")?;
    let is_debug = env::var("PROFILE").as_deref() == Ok("debug");

    let resource_path = out_dir.join("inviscid.rc");
    // GPUI loads resource 1 as the native window and taskbar icon; VERSIONINFO provides the Windows display name.
    fs::write(
        &resource_path,
        build_windows_rc(major, minor, patch, &pkg_version, is_debug),
    )?;

    embed_resource::compile_for(resource_path, ["inviscid"], embed_resource::NONE)
        .manifest_required()?;
    Ok(())
}
