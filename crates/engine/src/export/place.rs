use std::io;
use std::path::Path;

use super::ExportOptions;
use super::options::{Conflict, DestinationMode};
use super::prepare::{BatchOutput, Destination};

/// Write an exported or rendered file on disk: its folder is created if needed, and the file is
/// replaced atomically ([`lightcraft_catalog::safe_file::write_atomic_nosync`]: a temp file
/// renamed into place), so a failure part-way leaves any previous file intact and no truncated
/// one. Not synced to disk (issue #134): an export can always be made again from the original.
/// The native writer behind exports, renders and screenshots (app, CLI, MCP).
pub fn write_file(path: &str, bytes: &[u8]) -> Result<(), String> {
    write_with(path, bytes, false)
}

/// [`write_file`], synced to disk: for a written file that becomes a library photo (Edit a Copy)
/// and so can't simply be exported again once the catalog points at it.
pub fn write_file_durable(path: &str, bytes: &[u8]) -> Result<(), String> {
    write_with(path, bytes, true)
}

/// Write `path` only when nothing exists there: the destination is prepared as a complete temp
/// file and published with create-new semantics, so a file that appears after a caller's check is
/// never replaced. Screenshots of an initially absent path use this instead of the overwriting
/// writer.
pub fn write_file_new(path: &str, bytes: &[u8]) -> Result<(), String> {
    let write = || {
        let path = Path::new(path);
        create_parent(path)?;
        lightcraft_catalog::safe_file::write_new_unique_open(&mut std::iter::once(path.to_path_buf()), bytes)
    };
    write().map(|_| ()).map_err(|e| format!("{path}: {e}"))
}

fn create_parent(path: &Path) -> io::Result<()> {
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir)?;
    }
    Ok(())
}

/// Content handed to the host's export group writer.
pub enum ExportData<'a> {
    Bytes(&'a [u8]),
    Original { path: &'a str, len: u64 },
}

impl ExportData<'_> {
    /// Write the content to a staging file. A byte count change aborts publication.
    pub fn write_to(&self, out: &mut dyn io::Write) -> io::Result<()> {
        use io::Read;
        match self {
            Self::Bytes(bytes) => out.write_all(bytes),
            Self::Original { path, len } => {
                let input = crate::read_file::open_regular(path).map_err(|e| io::Error::new(e.kind(), format!("{path}: {e}")))?;
                if input.metadata()?.len() != *len || io::copy(&mut input.take(len.saturating_add(1)), out)? != *len {
                    return Err(io::Error::other(format!("{path}: original file size changed since preparation")));
                }
                Ok(())
            }
        }
    }
}

/// Host writer for the complete export group in destination order. The final argument permits
/// replacing existing files. A host can use [`ExportData::write_to`] to stream an original.
pub type WriteExportGroup<'a> = dyn Fn(&[String], &[ExportData<'_>], bool) -> io::Result<()> + Send + Sync + 'a;

/// What an export asks of the disk it writes to ([`run_batch`](super::run_batch)).
#[derive(Clone, Copy)]
pub struct Disk<'a> {
    /// Whether a path is taken.
    pub exists: &'a dyn Fn(&str) -> bool,
    /// Whether two existing paths are one file: on a disk that doesn't tell letter case apart,
    /// `sunset.jpg` is the `Sunset.jpg` written before; on one that doesn't tell Unicode forms
    /// apart (APFS, HFS+), a decomposed `Café.jpg` is the composed one.
    pub same_file: &'a dyn Fn(&str, &str) -> bool,
    /// Optional host writer for streaming originals and publishing with create-new semantics.
    pub write_export_group: Option<&'a WriteExportGroup<'a>>,
}

impl Disk<'static> {
    /// The file system the native writers write to (app, CLI, MCP): [`std::path::Path::exists`],
    /// and the files' identity on disk ([`lightcraft_catalog::safe_file::same_file_identity`]).
    /// Where that can't be read (a volume without file indexes), resolved paths are compared
    /// ([`lightcraft_catalog::safe_file::same_file`]).
    pub fn native() -> Disk<'static> {
        fn exists(path: &str) -> bool {
            std::path::Path::new(path).exists()
        }
        fn same_file(a: &str, b: &str) -> bool {
            use lightcraft_catalog::safe_file::{same_file, same_file_identity};
            let (a, b) = (std::path::Path::new(a), std::path::Path::new(b));
            same_file_identity(a, b).unwrap_or_else(|| same_file(a, b))
        }
        Disk { exists: &exists, same_file: &same_file, write_export_group: None }
    }

    /// The native export writer, with atomic create-new for numbered and skipped destinations.
    pub fn native_writer() -> Disk<'static> {
        Disk { write_export_group: Some(&write_export_group), ..Self::native() }
    }
}

impl<'a> Disk<'a> {
    /// A disk that answers `exists` and on which no two paths are one file.
    pub fn with_exists(exists: &'a dyn Fn(&str) -> bool) -> Disk<'a> {
        fn never(_: &str, _: &str) -> bool {
            false
        }
        Disk { exists, same_file: &never, write_export_group: None }
    }
}

/// Publish a native export group, restoring previous files if publication fails.
pub fn write_export_group(files: &[String], data: &[ExportData<'_>], replace: bool) -> io::Result<()> {
    use lightcraft_catalog::safe_file::{StagedWrite, names_handle};
    if files.len() != data.len() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "export paths and contents differ in count"));
    }
    if replace && files.len() > 1 {
        let staged = files
            .iter()
            .map(Path::new)
            .zip(data)
            .map(|(path, data)| {
                create_parent(path)?;
                Ok((path, StagedWrite::new(path, &mut |out| data.write_to(out))?))
            })
            .collect::<io::Result<Vec<_>>>()?;
        // Serialize group publication within this process. Keep backups if restoring fails.
        static PUBLISH: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _publish = PUBLISH.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut changes = Vec::with_capacity(staged.len());
        for (path, stage) in &staged {
            let publish = (|| {
                let backup = StagedWrite::backup(path)?;
                let result = stage.publish(path);
                changes.push((*path, stage, backup, result.is_ok()));
                result
            })();
            if let Err(error) = publish {
                let mut rollback_errors = Vec::new();
                for (path, stage, backup, published) in changes.into_iter().rev() {
                    let result = if published && !stage.names_published_file(path) {
                        Err(io::Error::other("destination changed during publication"))
                    } else if let Some(backup) = &backup {
                        std::fs::rename(backup, path)
                    } else if published {
                        std::fs::remove_file(path)
                    } else {
                        Ok(())
                    };
                    if let Err(rollback) = result {
                        let recovery = backup.map_or_else(String::new, |p| format!(" (previous file kept at {})", p.display()));
                        rollback_errors.push(format!("{}: {rollback}{recovery}", path.display()));
                    }
                }
                return if rollback_errors.is_empty() {
                    Err(error)
                } else {
                    Err(io::Error::other(format!("{error}; rollback failed: {}", rollback_errors.join(", "))))
                };
            }
        }
        for (_, _, backup, _) in changes {
            if let Some(backup) = backup {
                std::fs::remove_file(&backup)
                    .map_err(|error| io::Error::other(format!("export published; could not remove backup {}: {error}", backup.display())))?;
            }
        }
        return Ok(());
    }
    let mut created = Vec::new();
    for (path, data) in files.iter().map(Path::new).zip(data) {
        let result = (|| -> io::Result<_> {
            create_parent(path)?;
            let fill = &mut |out: &mut dyn io::Write| data.write_to(out);
            if replace {
                lightcraft_catalog::safe_file::write_atomic_nosync_with(path, fill)?;
                return Ok(None);
            }
            lightcraft_catalog::safe_file::write_new_unique_open_with(&mut std::iter::once(path.to_path_buf()), fill, None).map(Some)
        })();
        match result {
            Ok(Some(file)) => created.push(file),
            Ok(None) => {}
            Err(error) => {
                for (path, file) in created {
                    if names_handle(&path, &file) {
                        std::fs::remove_file(&path)
                            .map_err(|cleanup| io::Error::other(format!("{error}; could not remove {}: {cleanup}", path.display())))?;
                    }
                }
                return Err(error);
            }
        }
    }
    Ok(())
}

fn write_with(path: &str, bytes: &[u8], durable: bool) -> Result<(), String> {
    use lightcraft_catalog::safe_file::{write_atomic, write_atomic_nosync};
    let p = std::path::Path::new(path);
    if let Some(dir) = p.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    if durable { write_atomic(p, bytes) } else { write_atomic_nosync(p, bytes) }.map_err(|e| format!("{path}: {e}"))
}

/// The path of the sidecar with extension `ext` of the exported file `main`.
fn sidecar_path(main: &str, ext: &str) -> String {
    std::path::Path::new(main).with_extension(ext).to_string_lossy().to_string()
}

/// Where a batch's files go: each photo's path (destination folder, subfolder, conflict policy,
/// sidecars, never an original) and its write, in batch order.
pub(super) struct Placer<'a> {
    o: &'a ExportOptions,
    to: &'a Destination,
    pub(super) single: bool,
    taken: std::collections::HashSet<String>,
    /// [`Placer::taken`] by [`fold_key`]: the batch's files a name in another case or Unicode
    /// form may be.
    taken_folded: std::collections::HashMap<String, Vec<String>>,
    pub(super) out: Vec<serde_json::Value>,
    write: &'a mut dyn FnMut(&str, &[u8]) -> Result<(), String>,
    pub(super) disk: Disk<'a>,
    stop_on_error: bool,
}

/// `path` in one case and one Unicode form, so names that differ only in letter case
/// (`Sunset.jpg`, `sunset.jpg`) or in how their accents are encoded (`Café.jpg` with a composed
/// `é` or with `e` and a combining accent, as names from macOS and from typed text can be) share
/// it. Upper case: lower case tells the Greek final sigma apart (`Φως`, `ΦΩΣ` → `φως`, `φωσ`).
/// Lower case first: some letters are upper case already and still fold to another one, as a
/// disk folds them (`ϴ` and `θ`, `ẞ` and `ß`). Decomposed before the case change, so canonically
/// equivalent names give one key. Wider than a disk's own folding, which only costs a
/// [`Disk::same_file`] question.
pub(crate) fn fold_key(path: &str) -> String {
    use unicode_normalization::UnicodeNormalization;
    path.nfd().collect::<String>().to_lowercase().to_uppercase().nfd().collect()
}

fn join_path(a: &str, b: &str) -> String {
    if a.is_empty() { b.to_string() } else { format!("{}/{b}", a.trim_end_matches('/')) }
}

/// A subfolder that stays inside the destination folder (issue #2571): `\`, `:` and NUL become `_`
/// (so no drive, root or Windows separator), and empty, `.` and `..` parts are dropped; `a/b` still
/// nests. Applied where the folder is used, so presets and the Export dialog's field are covered too.
pub fn clean_subfolder(s: &str) -> String {
    let s = s.trim().replace(['\\', ':', '\0'], "_");
    s.split('/').map(str::trim).filter(|p| !p.is_empty() && *p != "." && *p != "..").collect::<Vec<_>>().join("/")
}

/// Clean an album name so it is safe to use as a directory or path component.
///
/// Characters `/ \ : * ? " < > | \0` and control characters become `_`, and surrounding
/// whitespace and dots are trimmed. Windows-reserved device names (`CON`, `PRN`, `AUX`, `NUL`,
/// `COM1`–`COM9`, `LPT1`–`LPT9`, plus superscript forms `COM¹`–`COM³`, `LPT¹`–`LPT³`, case-insensitive)
/// get `_` inserted after the base component so they remain usable directory components. The result
/// may be empty if the album name consisted entirely of dots or whitespace.
pub fn clean_album_name(album: &str) -> String {
    let mut s: String = album
        .chars()
        .map(|c| if matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '\0') || c.is_control() { '_' } else { c })
        .collect();
    loop {
        let trimmed = s.trim().trim_matches('.');
        if trimmed == s {
            break;
        }
        s = trimmed.to_string();
    }
    let base = s.split('.').next().unwrap_or(&s);
    let upper = base.to_uppercase();
    if matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
            | "COM¹"
            | "COM²"
            | "COM³"
            | "LPT¹"
            | "LPT²"
            | "LPT³"
    ) {
        s.insert(base.len(), '_');
    }
    s
}

/// Expand `{album}`, `{date}`, `{hour}` variables in a subfolder template, and clean the result
/// so it stays safely inside the destination folder.
///
/// `{date}` and `{hour}` are expanded before `{album}`, so an album name that contains token-like
/// text (such as `{date}` or `{hour}`) is never double-expanded.
///
/// - `album`: the active album name, cleaned with [`clean_album_name`]; `None` expands `{album}` to `""`.
/// - `now`: the local date and time for `{date}` (YYYYMMDD) and `{hour}` (HHMM), as the person's clock shows it
///   ([`local_now`]); `None` uses the time now.
/// - Unknown tokens are left unchanged. The result passes through [`clean_subfolder`].
///
/// E.g. `"{album}/{date}_{hour}"` with album `"Vacation"` produces `"Vacation/20261107_0230"`.
///
/// Returns immediately without timestamp formatting or album lookup if `template` is empty or has no `{`.
pub fn expand_subfolder(template: &str, album: Option<&str>, now: Option<chrono::NaiveDateTime>) -> String {
    if template.is_empty() || !template.contains('{') {
        return clean_subfolder(template);
    }
    let now = now.or_else(local_now).unwrap_or_default();
    let date_str = now.format("%Y%m%d").to_string();
    let hour_str = now.format("%H%M").to_string();
    let album_str = album.map(clean_album_name).unwrap_or_default();

    let res = template.replace("{date}", &date_str).replace("{hour}", &hour_str).replace("{album}", &album_str);

    clean_subfolder(&res)
}

/// The date and time now on the person's clock, for `{date}` and `{hour}`: the host's zone, with the offset in force
/// now ([`crate::import::local_civil`]; the web build has no zone to read and uses UTC). A folder named by its
/// export date is named by the day the person exported on, not by UTC's, which is the next or the previous day
/// for part of every day away from UTC.
pub(super) fn local_now() -> Option<chrono::NaiveDateTime> {
    let since = web_time::SystemTime::now().duration_since(web_time::UNIX_EPOCH).unwrap_or_default();
    let secs = i64::try_from(since.as_secs()).unwrap_or(i64::MAX);
    chrono::NaiveDateTime::parse_from_str(&crate::import::local_civil(secs), "%Y-%m-%dT%H:%M:%S").ok()
}

impl<'a> Placer<'a> {
    pub(super) fn new(
        o: &'a ExportOptions,
        to: &'a Destination,
        write: &'a mut dyn FnMut(&str, &[u8]) -> Result<(), String>,
        disk: Disk<'a>,
        stop_on_error: bool,
    ) -> Placer<'a> {
        let (taken, taken_folded) = Default::default();
        Placer { o, to, single: false, taken, taken_folded, out: Vec::new(), write, disk, stop_on_error }
    }

    /// The folder photo `name` (its original in `source_dir`) is written to: the batch's folder or
    /// the photo's own ([`DestinationMode`]), plus the subfolder. An error for a photo with no
    /// folder of its own, or whose folder is gone: never a file written somewhere else instead.
    fn folder_for(&self, name: &str, source_dir: Option<&str>, subfolder: Option<&str>) -> Result<String, String> {
        let base = match self.o.destination_mode {
            DestinationMode::SpecificFolder => self.to.dir.clone(),
            DestinationMode::SameAsOriginal => {
                let Some(d) = source_dir else {
                    return Err(format!(
                        "{name}: the photo has no folder on disk (a demo photo or one in the browser's storage), so it can't be exported to the same folder as its original; choose a specific folder"
                    ));
                };
                if !(self.disk.exists)(d) {
                    return Err(format!("{name}: the original's folder is missing ({d}); reconnect it or choose a specific folder"));
                }
                d.to_string()
            }
        };
        let sub = subfolder.map(clean_subfolder).unwrap_or_else(|| expand_subfolder(&self.o.subfolder, None, None));
        Ok(if sub.is_empty() { base } else { join_path(&base, &sub) })
    }

    /// Place photo `photo`'s export result (file `name`, its original in `source_dir`): write it
    /// and record the outcome. `Err` only when it failed and `stop_on_error` is set.
    pub(super) fn place(
        &mut self,
        photo: lightcraft_catalog::PhotoId,
        name: String,
        source_dir: Option<&str>,
        subfolder: Option<&str>,
        guard: &crate::originals::OriginalGuard,
        e: Result<BatchOutput, String>,
    ) -> Result<(), String> {
        use serde_json::json;
        // an exact file path needs no folder
        let dir = if self.to.exact.is_some() && self.single { Ok(String::new()) } else { self.folder_for(&name, source_dir, subfolder) };
        let (o, exists) = (self.o, self.disk.exists);
        let (dir, (e, original)) = match dir.and_then(|dir| e.map(|e| (dir, e))) {
            Ok(v) => v,
            Err(err) if self.stop_on_error => return Err(err),
            Err(err) => {
                self.out.push(json!({"photo": photo.0, "file": name, "error": err}));
                return Ok(());
            }
        };
        let dir = dir.as_str();
        // the exported file and its sidecars
        let group = |main: &str| std::iter::once(main.to_string()).chain(e.sidecars.iter().map(|(x, _)| sidecar_path(main, x))).collect::<Vec<_>>();
        let exact = self.to.exact.as_deref().filter(|_| self.single);
        let base = exact.map_or_else(|| join_path(dir, &e.file_name), str::to_string);
        let (stem, ext) = e.file_name.rsplit_once('.').map_or((e.file_name.as_str(), None), |(a, b)| (a, Some(b)));
        let end = if exact.is_some() { 2 } else { 1_000_000 };
        let candidates = std::iter::once(base.clone())
            .chain((2..end).map(|n| join_path(dir, &ext.map_or_else(|| format!("{stem}-{n}"), |x| format!("{stem}-{n}.{x}")))));
        let (taken, folded, same_file) = (&self.taken, &self.taken_folded, self.disk.same_file);
        let mut skipped = None;
        let mut file = base.clone();
        let written = (|| {
            for path in candidates {
                let files = group(&path);
                if exact.is_none() {
                    // A file already placed by this batch always gets a new name.
                    if files.iter().any(|p| taken.contains(p) || folded.get(&fold_key(p)).is_some_and(|ours| ours.iter().any(|f| same_file(f, p)))) {
                        continue;
                    }
                    if o.conflict != Conflict::Overwrite && files.iter().any(|p| exists(p)) {
                        if o.conflict == Conflict::Unique {
                            continue;
                        }
                        skipped = Some(path);
                        break;
                    }
                }
                file = path.clone();
                for (i, f) in files.iter().enumerate() {
                    if files[..i].iter().any(|other| fold_key(other) == fold_key(f) || same_file(other, f)) {
                        return Err(format!("{path}: export file and sidecar destinations overlap"));
                    }
                    guard.check(Path::new(f))?;
                }
                let replace = exact.is_some() || o.conflict == Conflict::Overwrite;
                if let Some(write_export_group) = self.disk.write_export_group
                    && (!replace || original.is_some() || !e.sidecars.is_empty())
                {
                    let main = match &original {
                        Some((path, len)) => ExportData::Original { path, len: *len },
                        None => ExportData::Bytes(&e.bytes),
                    };
                    let data = std::iter::once(main).chain(e.sidecars.iter().map(|(_, bytes)| ExportData::Bytes(bytes))).collect::<Vec<_>>();
                    match write_export_group(&files, &data, replace) {
                        Ok(()) => {}
                        Err(error) if !replace && error.kind() == io::ErrorKind::AlreadyExists => {
                            if o.conflict == Conflict::Unique {
                                continue;
                            }
                            skipped = Some(path);
                            break;
                        }
                        Err(error) => return Err(format!("{path}: {error}")),
                    }
                } else {
                    let bytes = std::iter::once(e.bytes.as_slice()).chain(e.sidecars.iter().map(|(_, bytes)| bytes.as_slice()));
                    for (dest, bytes) in files.iter().zip(bytes) {
                        (self.write)(dest, bytes)?;
                    }
                }
                let sidecars = files.iter().skip(1).cloned().collect::<Vec<_>>();
                return Ok((path, files, sidecars));
            }
            Err(format!("{base}: no free file name"))
        })();
        if let Some(path) = skipped {
            self.out.push(json!({"skipped": path}));
            return Ok(());
        }
        match written {
            Ok((path, files, sidecars)) => {
                for f in &files {
                    self.taken_folded.entry(fold_key(f)).or_default().push(f.clone());
                }
                self.taken.extend(files);
                let bytes = original.as_ref().map_or(e.bytes.len() as u64, |(_, len)| *len);
                let mut entry = json!({"path": path, "width": e.width, "height": e.height, "bytes": bytes, "sidecars": sidecars});
                if let Some(why) = &e.gpu_fallback {
                    entry["gpuFallback"] = json!(why);
                }
                if let Some(why) = &e.location_removed {
                    entry["locationRemoved"] = json!(why);
                }
                if let Some(q) = e.limit_quality {
                    entry["quality"] = json!(q);
                }
                self.out.push(entry);
            }
            Err(err) if self.stop_on_error => return Err(err),
            Err(err) => self.out.push(json!({"photo": photo.0, "file": file, "error": err})),
        }
        Ok(())
    }
}
