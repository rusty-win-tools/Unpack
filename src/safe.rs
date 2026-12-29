use anyhow::{Context, Result, bail, ensure};
use std::{
    collections::{HashMap, HashSet},
    fs::{self, File, OpenOptions},
    io::{self, Write},
    os::windows::{ffi::OsStrExt, fs::MetadataExt, fs::OpenOptionsExt},
    path::{Component, Path, PathBuf, Prefix},
};
use tempfile::TempDir;
use windows_sys::Win32::Storage::FileSystem::*;

pub const MAX_ENTRIES: usize = 50_000;
pub const MAX_FILE: u64 = 2 << 30;
pub const MAX_TOTAL: u64 = 8 << 30;
pub const MAX_ARCHIVE: u64 = 9 << 30;
const MAX_NAMES: usize = 8 << 20;
const MAX_DEPTH: usize = 48;

pub fn check_name(name: &str) -> Result<()> {
    ensure!(
        !name.is_empty()
            && !name.ends_with(['.', ' '])
            && name.encode_utf16().count() <= 255
            && !name
                .chars()
                .any(|c| c.is_control() || "<>:\"/\\|?*".contains(c)),
        "Unsafe Windows path component: {name:?}"
    );
    let stem = name
        .split('.')
        .next()
        .unwrap()
        .trim_end()
        .to_ascii_uppercase();
    let number = stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"));
    ensure!(
        !matches!(
            stem.as_str(),
            "CON" | "NUL" | "PRN" | "AUX" | "CONIN$" | "CONOUT$" | "CLOCK$"
        ) && !number.is_some_and(
            |n| n.len() == 1 && "123456789".contains(n) || matches!(n, "¹" | "²" | "³")
        ),
        "Reserved Windows device name: {name}"
    );
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Member {
    pub name: String,
    pub dir: bool,
    pub size: u64,
    pub packed: Option<u64>,
}

impl Member {
    pub fn new(raw: &str, dir: bool, size: u64, packed: Option<u64>) -> Result<Self> {
        ensure!(raw.len() <= 4096, "An archive path is too long");
        let relative = raw.replace('\\', "/");
        let name = relative.trim_start_matches("./");
        let name = if dir {
            name.strip_suffix('/').unwrap_or(name)
        } else {
            name
        };
        ensure!(
            name.split('/').count() <= MAX_DEPTH,
            "Folder nesting exceeds {MAX_DEPTH} levels"
        );
        for component in name.split('/') {
            check_name(component).with_context(|| format!("Rejected archive path {raw:?}"))?;
        }
        ensure!(!dir || size == 0, "Unexpected directory data: {name}");
        ensure!(size <= MAX_FILE, "{name} exceeds the 2 GiB file limit");
        if let Some(n) = packed {
            ensure!(
                size <= 16 << 20 || size <= n.saturating_mul(4096),
                "Excessive expansion ratio: {name}"
            );
        }
        Ok(Self {
            name: name.into(),
            dir,
            size,
            packed,
        })
    }
}

#[derive(PartialEq)]
enum Node {
    File,
    Folder,
    ImplicitFolder,
}

#[derive(Default)]
pub struct Manifest {
    pub entries: Vec<Member>,
    pub total: u64,
    names: usize,
    paths: HashMap<String, Node>,
}

impl Manifest {
    pub fn add(&mut self, item: Member) -> Result<()> {
        ensure!(
            self.entries.len() < MAX_ENTRIES,
            "More than {MAX_ENTRIES} entries"
        );
        self.total += item.size;
        self.names += item.name.len();
        ensure!(self.total <= MAX_TOTAL, "Expanded data exceeds 8 GiB");
        ensure!(self.names <= MAX_NAMES, "Archive names exceed 8 MiB");
        let path = item.name.to_uppercase();
        for (n, _) in path.match_indices('/') {
            let parent = self
                .paths
                .entry(path[..n].into())
                .or_insert(Node::ImplicitFolder);
            ensure!(
                *parent != Node::File,
                "File and folder conflict: {}",
                item.name
            );
        }
        let previous = self
            .paths
            .insert(path, if item.dir { Node::Folder } else { Node::File });
        ensure!(
            previous.is_none() || item.dir && previous == Some(Node::ImplicitFolder),
            "Duplicate or conflicting name: {}",
            item.name
        );
        ensure!(self.paths.len() <= MAX_ENTRIES, "Too many output paths");
        self.entries.push(item);
        Ok(())
    }
}

fn local_path(path: &Path) -> Result<()> {
    let mut parts = path.components();
    ensure!(
        matches!(parts.next(),Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_)))
            && parts.next() == Some(Component::RootDir),
        "Choose an absolute drive path, not a device or network path"
    );
    for part in parts {
        ensure!(
            matches!(part, Component::Normal(_)),
            "Invalid path component"
        );
        check_name(part.as_os_str().to_str().context("Non-Unicode path")?)?;
    }
    Ok(())
}

pub fn regular(meta: &fs::Metadata) -> Result<()> {
    ensure!(
        meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
        "Links, junctions and reparse points are not supported"
    );
    Ok(())
}

fn folder(path: &Path) -> Result<File> {
    // Do not follow the final component, and deny replacement while traversing children.
    let handle = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .with_context(|| format!("Open folder {}", path.display()))?;
    let meta = handle.metadata()?;
    regular(&meta)?;
    ensure!(meta.is_dir(), "{} is not a folder", path.display());
    Ok(handle)
}

pub fn guard_dirs(path: &Path) -> Result<Vec<File>> {
    local_path(path)?;
    let mut locks = vec![];
    for dir in path
        .ancestors()
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .skip(1)
    {
        locks.push(folder(dir)?);
    }
    Ok(locks)
}

pub fn input(path: &Path) -> Result<File> {
    local_path(path)?;
    let _locks = guard_dirs(path.parent().context("Select a file")?)?;
    let file = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .with_context(|| format!("Open {}", path.display()))?;
    let meta = file.metadata()?;
    regular(&meta)?;
    ensure!(meta.is_file(), "Expected a regular file");
    Ok(file)
}

pub fn new_destination(path: &Path) -> Result<Vec<File>> {
    local_path(path)?;
    ensure!(
        path.as_os_str().encode_wide().count() < 260,
        "Destination exceeds 259 characters"
    );
    let locks = guard_dirs(path.parent().context("Choose an output location")?)?;
    match fs::symlink_metadata(path) {
        Ok(_) => bail!(
            "{} already exists. Choose a new name; existing files and folders are never replaced.",
            path.display()
        ),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(locks),
        Err(e) => Err(e.into()),
    }
}

pub struct Stage {
    _locks: Vec<File>,
    target: PathBuf,
    temp: TempDir,
    created: HashSet<String>,
}

impl Stage {
    pub fn new(target: &Path) -> Result<Self> {
        let locks = new_destination(target)?;
        let temp = TempDir::new_in(target.parent().unwrap())?;
        Ok(Self {
            _locks: locks,
            target: target.into(),
            temp,
            created: HashSet::new(),
        })
    }

    pub fn create(&mut self, item: &Member) -> Result<Option<File>> {
        let mut path = self.temp.path().to_owned();
        let mut handles = vec![folder(&path)?];
        let mut parts = item.name.split('/').peekable();
        while let Some(part) = parts.next() {
            path.push(part);
            if parts.peek().is_none() && !item.dir {
                return Ok(Some(
                    OpenOptions::new()
                        .write(true)
                        .share_mode(0)
                        .create_new(true)
                        .open(path)?,
                ));
            }
            if self.created.insert(path.to_string_lossy().to_uppercase()) {
                fs::create_dir(&path)?;
            }
            handles.push(folder(&path)?);
        }
        Ok(None)
    }

    pub fn publish(self) -> Result<()> {
        let wide = |path: &Path| {
            path.as_os_str()
                .encode_wide()
                .chain([0])
                .collect::<Vec<_>>()
        };
        let from = wide(self.temp.path());
        let to = wide(&self.target);
        // Both paths are NUL-terminated and on the same volume. Deliberately
        // omit REPLACE_EXISTING even if a destination appeared after preflight.
        if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), MOVEFILE_WRITE_THROUGH) } == 0 {
            return Err(io::Error::last_os_error())
                .context("Could not publish the new folder without overwriting");
        }
        let _ = self.temp.keep();
        Ok(())
    }
}

pub type Tick<'a> = &'a dyn Fn(&str, u64, u64) -> bool;

pub fn notify(tick: Tick<'_>, name: &str, n: u64, total: u64) -> io::Result<()> {
    if tick(name, n, total) {
        Ok(())
    } else {
        Err(io::Error::other("Cancelled"))
    }
}

pub struct Meter<'a> {
    pub tick: Tick<'a>,
    pub done: u64,
    pub total: u64,
}

impl Meter<'_> {
    pub fn transfer(
        &mut self,
        item: &Member,
        sink: &mut dyn Write,
        send: impl FnOnce(&mut dyn Write) -> Result<()>,
    ) -> Result<()> {
        notify(self.tick, &item.name, self.done, self.total)?;
        let mut bounded = Bounded {
            sink,
            meter: self,
            item,
            left: item.size,
        };
        send(&mut bounded)?;
        ensure!(bounded.left == 0, "Truncated entry: {}", item.name);
        bounded.flush()?;
        Ok(())
    }
}

struct Bounded<'a, 'b> {
    sink: &'a mut dyn Write,
    meter: &'a mut Meter<'b>,
    item: &'a Member,
    left: u64,
}

impl Write for Bounded<'_, '_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() as u64 > self.left || self.meter.done + bytes.len() as u64 > self.meter.total
        {
            return Err(io::Error::other("Decoded data exceeds the declared size"));
        }
        let n = self.sink.write(bytes)?;
        self.left -= n as u64;
        self.meter.done += n as u64;
        notify(
            self.meter.tick,
            &self.item.name,
            self.meter.done,
            self.meter.total,
        )?;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.sink.flush()
    }
}
