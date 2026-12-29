//! Gives the Windows program its icon and the details that Windows shows about it.

use std::{env, error::Error, fs, path::PathBuf};

fn main() -> Result<(), Box<dyn Error>> {
    println!("cargo:rerun-if-changed=../../packaging/windows/tuxbox.ico");
    if env::var("CARGO_CFG_WINDOWS").is_err() {
        return Ok(());
    }
    let version = env::var("CARGO_PKG_VERSION")?;
    let numbers = version.split(['.', '-']).take(3).collect::<Vec<_>>().join(",");
    let icon = fs::canonicalize("../../packaging/windows/tuxbox.ico")?.to_string_lossy().replace('\\', r"\\");
    // GPUI takes icon number 1 for its windows.
    let resources = format!(
        r#"#pragma code_page(65001)
1 ICON "{icon}"
1 VERSIONINFO
FILEVERSION {numbers},0
PRODUCTVERSION {numbers},0
FILEOS 0x40004
FILETYPE 1
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "040904B0"
        BEGIN
            VALUE "CompanyName", "TuxBox"
            VALUE "FileDescription", "TuxBox"
            VALUE "FileVersion", "{version}"
            VALUE "OriginalFilename", "tuxbox.exe"
            VALUE "ProductName", "TuxBox"
            VALUE "ProductVersion", "{version}"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x409, 1200
    END
END
"#
    );
    let file = PathBuf::from(env::var("OUT_DIR")?).join("tuxbox.rc");
    fs::write(&file, resources)?;
    embed_resource::compile(file, embed_resource::NONE).manifest_required()?;
    Ok(())
}
