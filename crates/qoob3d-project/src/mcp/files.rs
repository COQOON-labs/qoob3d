//! The confined file tools (AG-MC-03): paths relative to the project, only
//! `qoob3d.toml` and files under the five project folders, only text
//! formats, at most 1 MiB. Any symbolic link on the way is refused, so a
//! path means the same file for the check and for the access. Task files
//! are read-only here: they change through the task tools and their role
//! rules. Reference files the human put into the project (STEP, STL, 3MF)
//! are listed as `imports` with their size; scripts read them with
//! `import_step` and `import_mesh`, the file tools never (AG-MC-11). Photos
//! are listed as `photos`; `photo_info` reads their camera (AG-MC-20).

use std::path::{Component, Path, PathBuf};

use serde_json::{Value, json};

use qoob3d_core::fs::write_atomic;
use qoob3d_core::project::layout;

const EXTENSIONS: [&str; 3] = ["rhai", "toml", "md"];
/// Importable extensions (lower case) and the script function that reads them.
const IMPORTS: [(&str, &str); 4] = [
    ("step", "import_step"),
    ("stp", "import_step"),
    ("stl", "import_mesh"),
    ("3mf", "import_mesh"),
];
/// Extensions (lower case) of photos `photo_info` reads.
const PHOTOS: [&str; 5] = ["jpg", "jpeg", "heic", "heif", "png"];
const MAX_BYTES: u64 = 1 << 20;

/// The plain components of a project-relative path.
fn components(relative: &str) -> Result<Vec<&str>, String> {
    let path = Path::new(relative);
    let parts: Option<Vec<&str>> = path
        .components()
        .map(|c| match c {
            Component::Normal(name) => name.to_str().filter(|n| *n != layout::DATA_DIR),
            _ => None,
        })
        .collect();
    parts.filter(|p| !p.is_empty()).ok_or_else(|| {
        format!("{relative:?} must be a path inside the project without `..` and `.qoob3d`")
    })
}

/// `root` joined with `parts`; no existing component may be a symlink.
fn without_links(root: &Path, parts: &[&str]) -> Result<PathBuf, String> {
    let mut path = root.to_owned();
    for part in parts {
        path.push(part);
        if std::fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_symlink()) {
            return Err(format!("{} is a symbolic link", parts.join("/")));
        }
    }
    Ok(path)
}

/// The project file `relative` of our own writing (`fit_sample`'s font): a
/// path inside the project, reached without a symbolic link, of any kind.
pub(super) fn confined(root: &Path, relative: &str) -> Result<PathBuf, String> {
    without_links(root, &components(relative)?)
}

fn allowed_extension(name: &str) -> bool {
    Path::new(name).extension().is_some_and(|e| EXTENSIONS.iter().any(|x| e == *x))
}

/// The script function that imports `name`, if it is a reference file.
fn import_function(name: &str) -> Option<&'static str> {
    let extension = Path::new(name).extension()?.to_str()?.to_ascii_lowercase();
    IMPORTS.iter().find(|(x, _)| *x == extension).map(|(_, function)| *function)
}

fn is_photo(name: &str) -> bool {
    let extension = Path::new(name).extension().and_then(|e| e.to_str());
    extension.is_some_and(|e| PHOTOS.contains(&e.to_ascii_lowercase().as_str()))
}

/// The photo `relative` for `photo_info`: a picture file in one of the
/// project folders, reached without a symbolic link.
pub(super) fn photo(root: &Path, relative: &str) -> Result<PathBuf, String> {
    let parts = components(relative)?;
    let name = parts.last().copied().unwrap_or_default();
    if parts.len() < 2 || !layout::FOLDERS.contains(&parts[0]) || !is_photo(name) {
        return Err(format!(
            "{relative:?}: photos are .jpg, .jpeg, .heic, .heif or .png files under lib/ (or              another project folder); the human puts them there"
        ));
    }
    let path = without_links(root, &parts)?;
    if !path.is_file() {
        return Err(format!("{relative:?} is not a file"));
    }
    Ok(path)
}

/// The file `relative` if the file tools may touch it.
fn file(root: &Path, relative: &str) -> Result<PathBuf, String> {
    let parts = components(relative)?;
    let placed = match parts.as_slice() {
        [name] => *name == layout::CONFIG_FILE,
        [folder, ..] => layout::FOLDERS.contains(folder),
        [] => false,
    };
    if !placed {
        return Err(format!(
            "{relative:?}: only {} and files under parts/, lib/, values/, checks/ and tasks/",
            layout::CONFIG_FILE
        ));
    }
    let name = parts.last().copied().unwrap_or_default();
    if is_photo(name) {
        return Err(format!(
            "{relative:?} is a photo, not text: photo_info {{path: \"{relative}\"}} reads its \
             camera"
        ));
    }
    if let Some(function) = import_function(name) {
        return Err(format!(
            "{relative:?} is a reference file, not text: scripts read it with \
             {function}(\"{relative}\")"
        ));
    }
    if !allowed_extension(name) {
        return Err(format!("{relative:?}: only .rhai, .toml and .md files"));
    }
    without_links(root, &parts)
}

fn too_large(relative: &str, bytes: u64) -> String {
    format!("{relative:?} has {bytes} bytes; the limit is {MAX_BYTES} (1 MiB)")
}

/// `file_read {path}` → `{path, content}`.
pub(super) fn read(root: &Path, relative: &str) -> Result<Value, String> {
    let path = file(root, relative)?;
    let meta = std::fs::metadata(&path).map_err(|e| format!("{relative:?}: {e}"))?;
    if !meta.is_file() {
        return Err(format!("{relative:?} is not a file"));
    }
    if meta.len() > MAX_BYTES {
        return Err(too_large(relative, meta.len()));
    }
    let content = std::fs::read_to_string(&path).map_err(|e| format!("{relative:?}: {e}"))?;
    Ok(json!({"path": relative, "content": content}))
}

/// Files one `files_write` takes at most.
pub(super) const MAX_FILES: usize = 200;

/// Where `content` may be written as the project file `relative`.
fn writable(root: &Path, relative: &str, content: &str) -> Result<PathBuf, String> {
    let path = file(root, relative)?;
    if components(relative)?.first() == Some(&"tasks") {
        return Err(format!(
            "{relative:?}: task files change only through task_create and task_update"
        ));
    }
    if content.len() as u64 > MAX_BYTES {
        return Err(too_large(relative, content.len() as u64));
    }
    if path.is_dir() {
        return Err(format!("{relative:?} is a folder"));
    }
    Ok(path)
}

/// `files_write {files: [{path, content}]}` → `[{path, bytes}]` (AG-MC-26):
/// every file is checked like `file_write` before the first one is
/// written, so a refused file leaves the project as it was.
pub(super) fn write_all(root: &Path, files: &[(&str, &str)]) -> Result<Vec<Value>, String> {
    if files.is_empty() || files.len() > MAX_FILES {
        return Err(format!("files must be 1 to {MAX_FILES} files, got {}", files.len()));
    }
    let mut paths = Vec::new();
    for (relative, content) in files {
        let path = writable(root, relative, content)?;
        if paths.contains(&path) {
            return Err(format!("{relative:?} is given twice"));
        }
        paths.push(path);
    }
    // A path that is a folder of another file cannot be both.
    for (relative, _) in files {
        let inside = format!("{relative}/");
        if let Some((other, _)) = files.iter().find(|(other, _)| other.starts_with(&inside)) {
            return Err(format!("{relative:?} is a file and the folder of {other:?}"));
        }
    }
    files.iter().map(|(relative, content)| write(root, relative, content)).collect()
}

/// `file_write {path, content}` → `{path, bytes}`; folders are created.
pub(super) fn write(root: &Path, relative: &str, content: &str) -> Result<Value, String> {
    let path = writable(root, relative, content)?;
    let io = |e: std::io::Error| format!("{relative:?}: {e}");
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder).map_err(io)?;
    }
    write_atomic(&path, content.as_bytes()).map_err(io)?;
    Ok(json!({"path": relative, "bytes": content.len()}))
}

/// What `file_list` finds: text files and reference files with their size.
#[derive(Default)]
struct Found {
    files: Vec<String>,
    imports: Vec<(String, u64)>,
    photos: Vec<(String, u64)>,
}

/// The allowed and the importable files below `folder` (project-relative
/// `prefix`), without following links.
fn walk(folder: &Path, prefix: &str, found: &mut Found) {
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else { continue };
        let relative = format!("{prefix}/{name}");
        match entry.file_type() {
            Ok(kind) if kind.is_dir() => walk(&entry.path(), &relative, found),
            Ok(kind) if kind.is_file() && allowed_extension(&name) => found.files.push(relative),
            Ok(kind) if kind.is_file() && import_function(&name).is_some() => {
                let size = entry.metadata().map_or(0, |m| m.len());
                found.imports.push((relative, size));
            }
            Ok(kind) if kind.is_file() && is_photo(&name) => {
                let size = entry.metadata().map_or(0, |m| m.len());
                found.photos.push((relative, size));
            }
            _ => {}
        }
    }
}

/// `file_list {dir?}` → `{files, imports, photos}`: sorted project-relative
/// paths, the reference files and the photos as `{path, size}`.
pub(super) fn list(root: &Path, dir: Option<&str>) -> Result<Value, String> {
    let mut found = Found::default();
    if let Some(dir) = dir {
        let parts = components(dir)?;
        if !parts.first().is_some_and(|folder| layout::FOLDERS.contains(folder)) {
            return Err(format!("{dir:?}: only parts/, lib/, values/, checks/ and tasks/"));
        }
        walk(&without_links(root, &parts)?, &parts.join("/"), &mut found);
    } else {
        if std::fs::symlink_metadata(root.join(layout::CONFIG_FILE)).is_ok_and(|m| m.is_file()) {
            found.files.push(layout::CONFIG_FILE.to_owned());
        }
        for folder in layout::FOLDERS {
            if let Ok(path) = without_links(root, &[folder]) {
                walk(&path, folder, &mut found);
            }
        }
    }
    found.files.sort();
    found.imports.sort();
    found.photos.sort();
    let sized = |list: Vec<(String, u64)>| -> Vec<Value> {
        list.into_iter().map(|(path, size)| json!({"path": path, "size": size})).collect()
    };
    Ok(json!({
        "files": found.files,
        "imports": sized(found.imports),
        "photos": sized(found.photos),
    }))
}
