//! The macOS app bundle and the app icon (WA-OP-05, WA-OP-06).
//!
//! `qoob3d bundle` writes `QOOB3D.app` around the executable that runs it,
//! so the app starts from the Finder and the Dock. The bundle is built
//! beside its place and renamed into it; a folder of the same name that
//! `bundle` did not write is never replaced.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, bail};
use eframe::egui::IconData;

/// Folder name of the bundle.
pub const NAME: &str = "QOOB3D.app";
/// `CFBundleIdentifier`; an existing bundle with it is ours and may be replaced.
pub const IDENTIFIER: &str = "com.coqoon.qoob3d";
const EXECUTABLE: &str = "qoob3d";
const ICON_FILE: &str = "qoob3d.icns";
/// The icon, 1024 px, with the transparent margin of macOS icons.
const ICON_PNG: &[u8] = include_bytes!("../assets/icon.png");
/// The same picture in the sizes the Finder asks for, written by `iconutil`.
const ICNS: &[u8] = include_bytes!("../assets/qoob3d.icns");
/// What macOS shows when the app first reads a protected folder.
const FOLDER_ACCESS: &str = "QOOB3D shows and builds the project folders you open.";

/// The icon of the running app (WA-OP-06): the window's and, on macOS, the
/// Dock's, also when the app was not started from a bundle.
pub fn icon() -> anyhow::Result<IconData> {
    eframe::icon_data::from_png_bytes(ICON_PNG).context("the app icon is no PNG")
}

/// `Contents/Info.plist` of the bundle.
pub fn info_plist() -> String {
    let version = env!("CARGO_PKG_VERSION");
    let texts = [
        ("CFBundleDevelopmentRegion", "en"),
        ("CFBundleDisplayName", "QOOB3D"),
        ("CFBundleExecutable", EXECUTABLE),
        ("CFBundleIconFile", ICON_FILE),
        ("CFBundleIdentifier", IDENTIFIER),
        ("CFBundleInfoDictionaryVersion", "6.0"),
        ("CFBundleName", "QOOB3D"),
        ("CFBundlePackageType", "APPL"),
        ("CFBundleShortVersionString", version),
        ("CFBundleVersion", version),
        ("LSApplicationCategoryType", "public.app-category.graphics-design"),
        ("LSMinimumSystemVersion", "11.0"),
        ("NSDesktopFolderUsageDescription", FOLDER_ACCESS),
        ("NSDocumentsFolderUsageDescription", FOLDER_ACCESS),
        ("NSDownloadsFolderUsageDescription", FOLDER_ACCESS),
    ];
    let mut plist = String::from(concat!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n",
        "<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" ",
        "\"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n",
        "<plist version=\"1.0\">\n<dict>\n",
    ));
    for (key, text) in texts {
        plist.push_str(&format!("\t<key>{key}</key>\n\t<string>{text}</string>\n"));
    }
    plist.push_str("\t<key>NSHighResolutionCapable</key>\n\t<true/>\n</dict>\n</plist>\n");
    plist
}

/// `qoob3d bundle [DIR] [--link]`: the bundle around this executable.
pub fn run(dir: &Path, link: bool) -> anyhow::Result<()> {
    if !cfg!(target_os = "macos") {
        bail!("app bundles exist only on macOS; start the app with `qoob3d`");
    }
    let program = std::env::current_exe().context("the path of this executable")?;
    let app = install(dir, &program, link)?;
    println!("wrote {}", app.display());
    Ok(())
}

/// Writes `<dir>/QOOB3D.app` with a copy of `program`, or with a link to
/// it, and answers its path. An older bundle of ours is replaced only once
/// the new one is complete.
pub fn install(dir: &Path, program: &Path, link: bool) -> anyhow::Result<PathBuf> {
    if !dir.is_dir() {
        bail!("{} is not a folder", dir.display());
    }
    let program =
        program.canonicalize().with_context(|| format!("the executable {}", program.display()))?;
    let app = dir.join(NAME);
    let replaces = ours(&app)?;
    if link && replaces && program.starts_with(app.canonicalize()?) {
        bail!("--link from inside the app it replaces: run the executable you built instead");
    }
    let staging = dir.join(format!(".{NAME}.{}", std::process::id()));
    if staging.exists() {
        fs::remove_dir_all(&staging).with_context(|| format!("remove {}", staging.display()))?;
    }
    let placed = write(&staging, &program, link).and_then(|()| {
        if replaces {
            fs::remove_dir_all(&app).with_context(|| format!("remove {}", app.display()))?;
        }
        fs::rename(&staging, &app).with_context(|| format!("write {}", app.display()))
    });
    if placed.is_err() {
        fs::remove_dir_all(&staging).ok();
    }
    placed?;
    Ok(app)
}

/// Whether `app` is a bundle `install` wrote before. Nothing there is
/// `false`; anything else there is an error.
fn ours(app: &Path) -> anyhow::Result<bool> {
    let Ok(found) = fs::symlink_metadata(app) else {
        return Ok(false);
    };
    let plist = fs::read_to_string(app.join("Contents/Info.plist")).unwrap_or_default();
    if found.is_dir() && plist.contains(&format!("<string>{IDENTIFIER}</string>")) {
        return Ok(true);
    }
    bail!("{} was not written by `qoob3d bundle`; it is left as it is", app.display())
}

fn write(bundle: &Path, program: &Path, link: bool) -> anyhow::Result<()> {
    let contents = bundle.join("Contents");
    let failed = || format!("write {}", bundle.display());
    fs::create_dir_all(contents.join("MacOS")).with_context(failed)?;
    fs::create_dir_all(contents.join("Resources")).with_context(failed)?;
    fs::write(contents.join("Info.plist"), info_plist()).with_context(failed)?;
    fs::write(contents.join("PkgInfo"), "APPL????").with_context(failed)?;
    fs::write(contents.join("Resources").join(ICON_FILE), ICNS).with_context(failed)?;
    let executable = contents.join("MacOS").join(EXECUTABLE);
    if link {
        std::os::unix::fs::symlink(program, &executable).with_context(failed)?;
    } else {
        // `copy` keeps the permission bits, so the copy is executable.
        fs::copy(program, &executable).with_context(failed)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
