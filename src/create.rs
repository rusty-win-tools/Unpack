use crate::safe::{self, MAX_ENTRIES, Manifest, Member, Meter, Tick, notify};
use anyhow::{Context, Result, ensure};
use std::{
    collections::HashSet,
    fs,
    io::{self, BufReader},
    path::{Path, PathBuf},
    time::SystemTime,
};
use tempfile::NamedTempFile;
use time::OffsetDateTime;
use zip::{CompressionMethod, DateTime, ZipWriter, write::SimpleFileOptions};

#[derive(Debug, Default)]
pub struct Bundle {
    pub roots: Vec<PathBuf>,
    pub entries: Vec<Member>,
    pub total: u64,
    sources: Vec<(PathBuf, SystemTime)>,
}

fn file_name(path: &Path) -> Result<&str> {
    path.file_name()
        .and_then(|s| s.to_str())
        .context("Select a named file or folder with a Unicode path")
}

pub fn prepare(roots: Vec<PathBuf>, tick: Tick<'_>) -> Result<Bundle> {
    let mut bundle = Bundle::default();
    let mut manifest = Manifest::default();
    let mut seen = HashSet::new();
    for path in roots {
        let path = std::path::absolute(path)?;
        if seen.insert(path.to_string_lossy().to_uppercase()) {
            let _parent = safe::guard_dirs(
                path.parent()
                    .context("Choose a folder, not an entire drive")?,
            )?;
            gather(
                &path,
                file_name(&path)?.to_owned(),
                &mut manifest,
                &mut bundle.sources,
                tick,
            )
            .with_context(|| format!("Add {}", path.display()))?;
            bundle.roots.push(path);
        }
    }
    bundle.entries = manifest.entries;
    bundle.total = manifest.total;
    Ok(bundle)
}

fn gather(
    path: &Path,
    name: String,
    manifest: &mut Manifest,
    sources: &mut Vec<(PathBuf, SystemTime)>,
    tick: Tick<'_>,
) -> Result<()> {
    notify(tick, &name, sources.len() as u64, 0)?;
    let meta = fs::symlink_metadata(path)?;
    safe::regular(&meta)?;
    ensure!(
        meta.is_file() || meta.is_dir(),
        "Not a regular file or folder: {name}"
    );
    let size = if meta.is_dir() { 0 } else { meta.len() };
    manifest.add(Member::new(&name, meta.is_dir(), size, None)?)?;
    sources.push((path.into(), meta.modified()?));
    if meta.is_dir() {
        let _locks = safe::guard_dirs(path)?;
        let mut children = vec![];
        for child in fs::read_dir(path)? {
            children.push(child?.path());
            ensure!(
                children.len() + sources.len() <= MAX_ENTRIES,
                "Too many files"
            );
        }
        children.sort_unstable();
        for child in children {
            gather(
                &child,
                format!("{name}/{}", file_name(&child)?),
                manifest,
                sources,
                tick,
            )?;
        }
    }
    Ok(())
}

fn zip_time(time: SystemTime) -> DateTime {
    let dt = OffsetDateTime::from(time);
    DateTime::from_date_and_time(
        dt.year() as u16,
        dt.month() as u8,
        dt.day(),
        dt.hour(),
        dt.minute(),
        dt.second(),
    )
    .unwrap_or_default()
}

pub fn write(bundle: &Bundle, target: &Path, compress: bool, tick: Tick<'_>) -> Result<()> {
    ensure!(!bundle.entries.is_empty(), "Add files or folders first");
    let _locks = safe::new_destination(target)?;
    let mut temp = NamedTempFile::new_in(target.parent().unwrap())?;
    let mut writer = ZipWriter::new(temp.as_file_mut());
    let method = if compress {
        CompressionMethod::Deflated
    } else {
        CompressionMethod::Stored
    };
    let mut meter = Meter {
        tick,
        done: 0,
        total: bundle.total,
    };
    for (member, (source, modified)) in bundle.entries.iter().zip(&bundle.sources) {
        notify(tick, &member.name, meter.done, meter.total)?;
        let options = SimpleFileOptions::default().last_modified_time(zip_time(*modified));
        if member.dir {
            writer.add_directory(member.name.as_str(), options)?;
        } else {
            let mut file = BufReader::new(safe::input(source)?);
            let meta = file.get_ref().metadata()?;
            ensure!(
                meta.len() == member.size && meta.modified()? == *modified,
                "{} changed. Refresh the list.",
                member.name
            );
            writer.start_file(&member.name, options.compression_method(method))?;
            meter
                .transfer(member, &mut writer, |out| {
                    io::copy(&mut file, out)?;
                    Ok(())
                })
                .with_context(|| format!("Add {}", member.name))?;
        }
    }
    writer.finish()?.sync_all()?;
    notify(tick, "Finishing ZIP", bundle.total, bundle.total)?;
    temp.persist_noclobber(target)
        .context("Could not save ZIP without overwriting")?;
    Ok(())
}
