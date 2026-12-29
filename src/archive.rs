use crate::safe::{
    self, MAX_ARCHIVE, MAX_ENTRIES, MAX_FILE, MAX_TOTAL, Manifest, Member, Meter, Stage, Tick,
    notify,
};
use anyhow::{Context, Result, bail, ensure};
use flate2::read::MultiGzDecoder;
use sevenz_rust2::{ArchiveEntry, ArchiveReader, Password};
use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    time::SystemTime,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Zip,
    Seven,
    Rar,
    Tar,
    TarGz,
}

impl Format {
    pub fn label(self) -> &'static str {
        match self {
            Self::Zip => "ZIP",
            Self::Seven => "7z",
            Self::Rar => "RAR",
            Self::Tar => "TAR",
            Self::TarGz => "TAR.GZ",
        }
    }
}

#[derive(Debug)]
pub struct Catalog {
    pub path: PathBuf,
    pub format: Format,
    pub entries: Vec<Member>,
    pub total: u64,
    pub packed: u64,
    modified: SystemTime,
}

impl Catalog {
    pub fn include_children(&self, checked: &[bool]) -> Vec<bool> {
        let folders: HashSet<_> = self
            .entries
            .iter()
            .zip(checked)
            .filter(|(m, on)| **on && m.dir)
            .map(|(m, _)| m.name.to_uppercase())
            .collect();
        if folders.is_empty() {
            return checked.to_vec();
        }
        self.entries
            .iter()
            .zip(checked)
            .map(|(entry, &selected)| {
                if selected {
                    return true;
                }
                let path = entry.name.to_uppercase();
                path.match_indices('/')
                    .any(|(i, _)| folders.contains(&path[..i]))
            })
            .collect()
    }
}

pub fn list(path: &Path, tick: Tick<'_>) -> Result<Catalog> {
    let path = std::path::absolute(path)?;
    let mut file = safe::input(&path)?;
    let meta = file.metadata()?;
    let packed = meta.len();
    ensure!(
        (8..=MAX_ARCHIVE).contains(&packed),
        "Archive is empty, incomplete or larger than 9 GiB"
    );
    let mut signature = [0; 8];
    file.read_exact(&mut signature)?;
    file.rewind()?;
    let format = match &signature {
        [b'P', b'K', 3, 4, ..] | [b'P', b'K', 5, 6, ..] | [b'P', b'K', 6, 6, ..] => Format::Zip,
        [0x37, 0x7a, 0xbc, 0xaf, 0x27, 0x1c, ..] => Format::Seven,
        [b'R', b'a', b'r', b'!', 0x1a, 7, ..] => Format::Rar,
        [0x1f, 0x8b, ..] => Format::TarGz,
        _ if packed >= 512 => Format::Tar,
        _ => bail!("Not a supported archive. Choose ZIP, RAR, 7z, TAR or TAR.GZ."),
    };
    let mut manifest = Manifest::default();
    scan(file, format, &mut Pass::Listing(&mut manifest), tick)
        .with_context(|| format!("Cannot list {} as {}", path.display(), format.label()))?;
    ensure!(
        manifest.total <= 16 << 20 || manifest.total <= packed * 4096,
        "Excessive expansion ratio"
    );
    Ok(Catalog {
        path,
        format,
        entries: manifest.entries,
        total: manifest.total,
        packed,
        modified: meta.modified()?,
    })
}

/// None as the destination performs a full decode and integrity test without writing files.
pub fn extract(
    catalog: &Catalog,
    checked: &[bool],
    destination: Option<&Path>,
    tick: Tick<'_>,
) -> Result<()> {
    ensure!(
        checked.len() == catalog.entries.len() && checked.iter().any(|&b| b),
        "Select at least one entry"
    );
    let file = safe::input(&catalog.path)?;
    let meta = file.metadata()?;
    ensure!(
        meta.len() == catalog.packed && meta.modified()? == catalog.modified,
        "Archive changed. Reopen it before extracting."
    );
    let selected = catalog.include_children(checked);
    let mut remaining = HashMap::new();
    let mut total = 0;
    for (item, on) in catalog.entries.iter().zip(selected) {
        remaining.insert(item.name.as_str(), (item, on));
        if on {
            total += item.size;
        }
    }
    let mut stage = destination.map(Stage::new).transpose()?;
    let mut pass = Pass::Reading {
        remaining,
        stage: stage.as_mut(),
        meter: Meter {
            tick,
            done: 0,
            total,
        },
    };
    scan(file, catalog.format, &mut pass, tick)?;
    if let Pass::Reading {
        remaining, meter, ..
    } = pass
    {
        ensure!(
            remaining.is_empty() && meter.done == total,
            "Archive contents changed or are incomplete"
        );
    }
    notify(tick, "Finishing", total, total)?;
    if let Some(stage) = stage {
        stage.publish()?;
    }
    Ok(())
}

enum Pass<'a> {
    Listing(&'a mut Manifest),
    Reading {
        remaining: HashMap<&'a str, (&'a Member, bool)>,
        stage: Option<&'a mut Stage>,
        meter: Meter<'a>,
    },
}

impl Pass<'_> {
    fn checking(&self, tick: Tick<'_>, name: &str, n: usize, total: usize) -> io::Result<()> {
        match self {
            Self::Listing(_) => notify(tick, name, n as u64, total as u64),
            Self::Reading { meter, .. } => notify(tick, name, meter.done, meter.total),
        }
    }

    fn visit(
        &mut self,
        member: Member,
        send: impl FnOnce(&mut dyn Write) -> Result<()>,
    ) -> Result<()> {
        match self {
            Self::Listing(manifest) => manifest.add(member),
            Self::Reading {
                remaining,
                stage,
                meter,
            } => {
                // Solid 7z blocks can yield entries in a different order from the index.
                let (expected, selected) = remaining
                    .remove(member.name.as_str())
                    .context("Unexpected or duplicate entry")?;
                ensure!(
                    expected == &member,
                    "Archive entry changed: {}",
                    member.name
                );
                if !selected {
                    return Ok(());
                }
                let output = match stage {
                    Some(stage) => stage
                        .create(&member)
                        .with_context(|| format!("Create {}", member.name))?,
                    None => None,
                };
                if member.dir {
                    return Ok(());
                }
                let mut sink = io::sink();
                let mut writer = output.map(BufWriter::new);
                let destination: &mut dyn Write = match &mut writer {
                    Some(file) => file,
                    None => &mut sink,
                };
                meter
                    .transfer(&member, destination, send)
                    .with_context(|| format!("Decode {}", member.name))
            }
        }
    }
}

fn scan(file: File, format: Format, pass: &mut Pass<'_>, tick: Tick<'_>) -> Result<()> {
    notify(tick, "Reading archive index", 0, 0)?;
    match format {
        Format::Zip => zip_entries(file, pass, tick),
        Format::Seven => seven_entries(file, pass, tick),
        Format::Rar => rar_entries(file, pass, tick),
        Format::Tar => tar_entries(BufReader::new(file), pass, tick),
        Format::TarGz => tar_entries(MultiGzDecoder::new(BufReader::new(file)), pass, tick),
    }
}

// Limit index allocation before constructing ZipArchive, including ZIP64.
fn check_zip_index(file: &mut File) -> Result<()> {
    let len = file.metadata()?.len();
    let start = len.saturating_sub(65_535 + 22 + 20);
    file.seek(SeekFrom::Start(start))?;
    let mut tail = vec![0u8; (len - start) as usize];
    file.read_exact(&mut tail)?;
    let eocd = tail
        .windows(22)
        .enumerate()
        .rev()
        .find(|(i, block)| {
            block.starts_with(b"PK\x05\x06")
                && i + 22 + u16::from_le_bytes([block[20], block[21]]) as usize == tail.len()
        })
        .map(|(i, _)| i)
        .context("Missing ZIP end record")?;
    let record = &tail[eocd..];
    let u64_field = |data: &[u8]| u64::from_le_bytes(data.try_into().unwrap());
    let (count, size) = if eocd >= 20 && &tail[eocd - 20..eocd - 16] == b"PK\x06\x07" {
        let offset = u64_field(&tail[eocd - 12..eocd - 4]);
        file.seek(SeekFrom::Start(offset))?;
        let mut wide = [0; 56];
        file.read_exact(&mut wide)?;
        ensure!(
            wide.starts_with(b"PK\x06\x06") && u64_field(&wide[4..12]) <= 1 << 20,
            "Invalid ZIP64 record"
        );
        (
            u64_field(&wide[24..32]).max(u64_field(&wide[32..40])),
            u64_field(&wide[40..48]),
        )
    } else {
        let here = u16::from_le_bytes([record[8], record[9]]);
        let all = u16::from_le_bytes([record[10], record[11]]);
        (
            u64::from(here.max(all)),
            u64::from(u32::from_le_bytes(record[12..16].try_into().unwrap())),
        )
    };
    ensure!(
        count <= MAX_ENTRIES as u64 && size <= 64 << 20,
        "ZIP index exceeds the entry or memory limit"
    );
    file.rewind()?;
    Ok(())
}

fn zip_entries(mut file: File, pass: &mut Pass<'_>, tick: Tick<'_>) -> Result<()> {
    check_zip_index(&mut file)?;
    let mut zip = zip::ZipArchive::new(BufReader::new(file))?;
    ensure!(
        zip.len() <= MAX_ENTRIES && !zip.has_duplicate_names(),
        "Too many ZIP entries or duplicate names"
    );
    zip.validate_header_consistency()?;
    for i in 0..zip.len() {
        let entry = zip.by_index_data(i)?;
        let name = entry.name()?;
        pass.checking(tick, &name, i, zip.len())?;
        ensure!(
            !entry.encrypted(),
            "Encrypted ZIP entries are not supported: {name}"
        );
        let mode = entry.unix_mode().unwrap_or_default() & 0o170000;
        ensure!(
            !entry.is_symlink()
                && entry.external_attributes() & 0x400 == 0
                && matches!(mode, 0 | 0o100000 | 0o040000),
            "Links and special files are not allowed: {name}"
        );
        let member = Member::new(
            &name,
            entry.is_dir(),
            entry.size(),
            Some(entry.compressed_size()),
        )?;
        pass.visit(member, |out| {
            io::copy(&mut zip.by_index(i)?, out)?;
            Ok(())
        })?;
    }
    Ok(())
}

fn rar_entries(file: File, pass: &mut Pass<'_>, tick: Tick<'_>) -> Result<()> {
    let mut limits = rar_reader::Limits::default();
    limits.max_entries = MAX_ENTRIES as u32;
    limits.max_entry_size = MAX_FILE;
    limits.max_total_size = MAX_TOTAL;
    limits.max_memory = 256 << 20;
    let mut rar = rar_reader::Archive::with_limits(BufReader::new(file), limits)?;
    ensure!(
        !rar.is_multi_volume(),
        "Multi-volume RAR archives are not supported"
    );
    for i in 0..rar.entries().len() {
        let entry = &rar.entries()[i];
        pass.checking(tick, &entry.name, i, rar.entries().len())?;
        ensure!(!entry.encrypted, "Encrypted RAR entries are not supported");
        let dir = match entry.kind {
            rar_reader::EntryKind::File => false,
            rar_reader::EntryKind::Directory => true,
            _ => bail!("RAR links and references are not allowed: {}", entry.name),
        };
        let special = match entry.host_os {
            rar_reader::HostOs::Windows => entry.attributes & 0x400 != 0,
            rar_reader::HostOs::Unix => {
                !matches!(entry.attributes & 0o170000, 0 | 0o100000 | 0o040000)
            }
            _ => false,
        };
        ensure!(!special, "RAR special file is not allowed: {}", entry.name);
        let member = Member::new(&entry.name, dir, entry.size, Some(entry.packed_size))?;
        pass.visit(member, |out| {
            rar.extract(i, out)?;
            Ok(())
        })?;
    }
    Ok(())
}

fn seven_member(entry: &ArchiveEntry) -> Result<Member> {
    let mode = (entry.windows_attributes >> 16) & 0o170000;
    ensure!(
        !entry.is_anti_item
            && entry.windows_attributes & 0x400 == 0
            && matches!(mode, 0 | 0o100000 | 0o040000),
        "7z links, anti-items and special files are not allowed: {}",
        entry.name
    );
    // A solid block may share its compressed bytes among many files.
    Member::new(&entry.name, entry.is_directory, entry.size, None)
}

fn seven_entries(file: File, pass: &mut Pass<'_>, tick: Tick<'_>) -> Result<()> {
    let mut seven =
        ArchiveReader::new_with_memory_limit(BufReader::new(file), Password::empty(), 256 * 1024)?;
    let index = seven.archive();
    ensure!(index.files.len() <= MAX_ENTRIES, "Too many 7z entries");
    for (i, entry) in index.files.iter().enumerate() {
        pass.checking(tick, &entry.name, i, index.files.len())?;
        ensure!(
            !index.is_file_encrypted(i),
            "Encrypted 7z entries are not supported"
        );
        if let Pass::Listing(manifest) = pass {
            manifest.add(seven_member(entry)?)?;
        }
    }
    if matches!(pass, Pass::Reading { .. }) {
        seven.for_each_entries_with_decision_allowing_surplus(|entry, reader| {
            let item = seven_member(entry).map_err(seven_error)?;
            pass.visit(item, |out| {
                io::copy(reader, out)?;
                Ok(())
            })
            .map_err(seven_error)?;
            Ok(sevenz_rust2::EntryDecision::Continue)
        })?;
    }
    Ok(())
}

fn seven_error(error: anyhow::Error) -> sevenz_rust2::Error {
    sevenz_rust2::Error::Other(format!("{error:#}").into())
}

struct TarStream<'a, R> {
    inner: R,
    read: u64,
    tick: Tick<'a>,
}

impl<R: Read> Read for TarStream<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.read += n as u64;
        if self.read > MAX_ARCHIVE {
            return Err(io::Error::other("TAR stream exceeds 9 GiB"));
        }
        notify(self.tick, "", self.read, 0)?;
        Ok(n)
    }
}

fn tar_entries(reader: impl Read, pass: &mut Pass<'_>, tick: Tick<'_>) -> Result<()> {
    let stream = TarStream {
        inner: reader,
        read: 0,
        tick,
    };
    let mut tar = tar::Archive::new(stream);
    let mut path = None;
    let mut declared = None;
    // Read extension headers explicitly so a forged length cannot request an
    // unbounded allocation for a long path, PAX data, or a sparse map.
    for (index, entry) in tar.entries()?.raw(true).enumerate() {
        ensure!(index < MAX_ENTRIES * 3, "Too many TAR headers");
        let mut entry = entry?;
        let ty = entry.header().entry_type();
        if ty.is_gnu_longname() {
            ensure!(
                entry.size() <= 4096 && path.is_none(),
                "Invalid GNU long name"
            );
            let mut text = String::new();
            entry.read_to_string(&mut text)?;
            path = Some(text.strip_suffix('\0').unwrap_or(&text).to_owned());
            continue;
        }
        if ty.is_pax_local_extensions() || ty.is_pax_global_extensions() {
            ensure!(entry.size() <= 1 << 20, "TAR metadata exceeds 1 MiB");
            for extension in entry.pax_extensions()?.context("Invalid PAX metadata")? {
                let field = extension?;
                match field.key()? {
                    "path" if path.is_none() && !ty.is_pax_global_extensions() => {
                        path = Some(field.value()?.to_owned())
                    }
                    "size" if declared.is_none() && !ty.is_pax_global_extensions() => {
                        declared = Some(field.value()?.parse::<u64>()?)
                    }
                    "path" | "linkpath" | "size" => bail!("Ambiguous TAR path, size or link"),
                    field if field.starts_with("GNU.sparse") => {
                        bail!("Sparse TAR entries are not supported")
                    }
                    _ => (),
                }
            }
            continue;
        }
        ensure!(
            (ty.is_file() || ty.is_dir()) && entry.link_name_bytes().is_none(),
            "TAR links and special files are not allowed"
        );
        ensure!(
            declared.take().is_none_or(|n| n == entry.size()),
            "Conflicting TAR sizes"
        );
        let name = match path.take() {
            Some(path) => path,
            None => String::from_utf8(entry.path_bytes().into_owned())
                .context("TAR paths must be UTF-8")?,
        };
        if ty.is_dir() && (name == "." || name == "./") && entry.size() == 0 {
            continue;
        }
        pass.checking(tick, &name, index, 0)?;
        let member = Member::new(&name, ty.is_dir(), entry.size(), None)?;
        pass.visit(member, |out| {
            io::copy(&mut entry, out)?;
            Ok(())
        })?;
    }
    ensure!(
        path.is_none() && declared.is_none(),
        "Incomplete TAR metadata"
    );
    let mut stream = tar.into_inner();
    let mut trailing = [0u8; 8192];
    loop {
        let n = stream.read(&mut trailing)?;
        if n == 0 {
            break;
        }
        ensure!(
            trailing[..n].iter().all(|b| *b == 0),
            "Unexpected data after TAR end marker"
        );
    }
    Ok(())
}
