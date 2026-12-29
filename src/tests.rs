use super::{
    archive::{self, Format},
    create,
    safe::{MAX_FILE, Member, Meter},
};
use anyhow::Result;
use std::{
    fs::{self, File},
    io::Write,
    path::Path,
};
use tempfile::TempDir;
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

fn workspace() -> Result<TempDir> {
    Ok(TempDir::new_in(std::env::current_dir()?)?)
}

fn go(_: &str, _: u64, _: u64) -> bool {
    true
}

#[test]
fn zip_round_trip_select_files_or_folders_and_test_integrity() -> Result<()> {
    let dir = workspace()?;
    let folder = dir.path().join("Photos");
    fs::create_dir_all(folder.join("Empty"))?;
    fs::write(folder.join("a.txt"), "alpha")?;
    fs::write(folder.join("日本語.txt"), "other")?;
    let zip = dir.path().join("photos.zip");
    let plan = create::prepare(vec![folder], &go)?;
    create::write(&plan, &zip, true, &go)?;
    let catalog = archive::list(&zip, &go)?;
    assert_eq!(catalog.format, Format::Zip);
    assert_eq!(catalog.entries.len(), 4);
    let selection: Vec<_> = catalog
        .entries
        .iter()
        .map(|m| m.name == "Photos/a.txt")
        .collect();
    let single = dir.path().join("one");
    archive::extract(&catalog, &selection, Some(&single), &go)?;
    assert_eq!(fs::read_to_string(single.join(r"Photos\a.txt"))?, "alpha");
    assert!(!single.join(r"Photos\日本語.txt").exists());
    let group: Vec<_> = catalog.entries.iter().map(|m| m.name == "Photos").collect();
    let out = dir.path().join("group");
    archive::extract(&catalog, &group, Some(&out), &go)?;
    assert!(out.join(r"Photos\Empty").is_dir());
    assert_eq!(fs::read_to_string(out.join(r"Photos\日本語.txt"))?, "other");
    archive::extract(&catalog, &[true; 4], None, &go)?;
    Ok(())
}

fn stored_zip(path: &Path, names: &[&str]) -> Result<()> {
    let mut zip = ZipWriter::new(File::create_new(path)?);
    for name in names {
        zip.start_file(
            name,
            SimpleFileOptions::default().compression_method(CompressionMethod::Stored),
        )?;
        zip.write_all(b"original payload")?;
    }
    zip.finish()?;
    Ok(())
}

#[test]
fn rejects_unsafe_names_duplicates_links_and_file_folder_conflicts() -> Result<()> {
    let dir = workspace()?;
    for (n, names) in [
        vec!["../outside.txt"],
        vec!["/absolute"],
        vec![r"C:\bad"],
        vec![r"..\escape"],
        vec![r"\\server\share"],
        vec!["x:stream"],
        vec!["folder/COM1.txt"],
        vec!["x. /y"],
        vec!["A.txt", "a.TXT"],
        vec!["file", "file/sub"],
        vec!["foo/sub", "FOO"],
    ]
    .iter()
    .enumerate()
    {
        let path = dir.path().join(format!("reject-{n}.zip"));
        stored_zip(&path, names)?;
        assert!(archive::list(&path, &go).is_err(), "{names:?}");
    }
    let link = dir.path().join("link.zip");
    let mut zip = ZipWriter::new(File::create_new(&link)?);
    zip.add_symlink("link", "target", SimpleFileOptions::default())?;
    zip.finish()?;
    assert!(archive::list(&link, &go).is_err());
    let tar = dir.path().join("link.tar");
    let mut builder = tar::Builder::new(File::create_new(&tar)?);
    let mut h = tar::Header::new_gnu();
    h.set_entry_type(tar::EntryType::Link);
    h.set_size(0);
    builder.append_link(&mut h, "alias", "target")?;
    builder.into_inner()?;
    assert!(archive::list(&tar, &go).is_err());
    Ok(())
}

#[test]
fn existing_outputs_and_late_arrivals_are_never_replaced() -> Result<()> {
    let dir = workspace()?;
    let zip = dir.path().join("data.zip");
    stored_zip(&zip, &["a.txt"])?;
    let catalog = archive::list(&zip, &go)?;
    let out = dir.path().join("results");
    fs::create_dir(&out)?;
    fs::write(out.join("a.txt"), "keep")?;
    assert!(archive::extract(&catalog, &[true], Some(&out), &go).is_err());
    assert_eq!(fs::read_to_string(out.join("a.txt"))?, "keep");
    let late = dir.path().join("late");
    assert!(
        archive::extract(&catalog, &[true], Some(&late), &|name, _, _| {
            if name == "Finishing" {
                fs::write(&late, "late arrival").unwrap();
            }
            true
        })
        .is_err()
    );
    assert_eq!(fs::read_to_string(&late)?, "late arrival");
    let before = fs::read(&zip)?;
    let plan = create::prepare(vec![late], &go)?;
    assert!(create::write(&plan, &zip, false, &go).is_err());
    assert_eq!(fs::read(&zip)?, before);
    let pending = dir.path().join("new.zip");
    assert!(
        create::write(&plan, &pending, false, &|name, _, _| {
            if name == "Finishing ZIP" {
                fs::write(&pending, "keep me").unwrap();
            }
            true
        })
        .is_err()
    );
    assert_eq!(fs::read_to_string(pending)?, "keep me");
    Ok(())
}

#[test]
fn cancellation_and_corrupt_contents_leave_no_partial_results() -> Result<()> {
    let dir = workspace()?;
    let path = dir.path().join("data.zip");
    stored_zip(&path, &["one", "two"])?;
    let out = dir.path().join("out");
    let catalog = archive::list(&path, &go)?;
    assert!(
        archive::extract(&catalog, &[true, true], Some(&out), &|name, _, _| name
            != "two")
        .is_err()
    );
    assert!(!out.exists());
    let mut damaged = fs::read(&path)?;
    let at = damaged
        .windows(16)
        .rposition(|s| s == b"original payload")
        .unwrap();
    damaged[at] ^= 1;
    fs::write(&path, damaged)?;
    let catalog = archive::list(&path, &go)?;
    assert!(archive::extract(&catalog, &[true, true], Some(&out), &go).is_err());
    assert!(archive::extract(&catalog, &[true, true], None, &go).is_err());
    assert_eq!(fs::read_dir(dir.path())?.count(), 1);
    Ok(())
}

#[test]
fn rejects_declared_and_actual_size_overruns() -> Result<()> {
    let dir = workspace()?;
    let path = dir.path().join("large.tar");
    let mut header = tar::Header::new_ustar();
    header.set_path("large")?;
    header.set_size(MAX_FILE + 1);
    header.set_cksum();
    fs::write(&path, header.as_bytes())?;
    let error = archive::list(&path, &go).unwrap_err();
    assert!(format!("{error:#}").contains("2 GiB"));
    let member = Member::new("a", false, 2, None)?;
    let mut meter = Meter {
        tick: &go,
        done: 0,
        total: 20,
    };
    let mut result = vec![];
    assert!(
        meter
            .transfer(&member, &mut result, |out| {
                out.write_all(b"abc")?;
                Ok(())
            })
            .is_err()
    );
    assert!(result.is_empty());
    Ok(())
}

fn tar_bytes() -> Result<Vec<u8>> {
    let mut archive = tar::Builder::new(Vec::new());
    for (name, data) in [("folder/a", b"first"), ("folder/b", b"later")] {
        let mut h = tar::Header::new_gnu();
        h.set_size(data.len() as u64);
        archive.append_data(&mut h, name, &data[..])?;
    }
    Ok(archive.into_inner()?)
}

// Build a small, single-volume RAR 4 fixture from our own stored bytes.
fn rar_bytes() -> Vec<u8> {
    fn block(archive: &mut Vec<u8>, kind: u8, flags: u16, body: &[u8]) {
        let mut frame = vec![kind];
        frame.extend(flags.to_le_bytes());
        frame.extend((7 + body.len() as u16).to_le_bytes());
        frame.extend(body);
        archive.extend((crc32fast::hash(&frame) as u16).to_le_bytes());
        archive.extend(frame);
    }
    let mut bytes = b"Rar!\x1a\x07\0".to_vec();
    block(&mut bytes, 0x73, 0, &[0; 6]);
    for (name, data) in [(r"folder\a", b"first"), (r"folder\b", b"later")] {
        let mut header = vec![];
        header.extend((data.len() as u32).to_le_bytes());
        header.extend((data.len() as u32).to_le_bytes());
        header.push(2);
        header.extend(crc32fast::hash(data).to_le_bytes());
        header.extend([0, 0, 0, 0, 20, 0x30]);
        header.extend((name.len() as u16).to_le_bytes());
        header.extend(0x20u32.to_le_bytes());
        header.extend(name.as_bytes());
        block(&mut bytes, 0x74, 0x8000, &header);
        bytes.extend(data);
    }
    block(&mut bytes, 0x7b, 0, &[]);
    bytes
}

#[test]
fn real_rar_7z_tar_and_gzip_support_listing_selection_and_full_extraction() -> Result<()> {
    let dir = workspace()?;
    let tar = tar_bytes()?;
    let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    gzip.write_all(&tar)?;
    fs::write(dir.path().join("data.tar.gz"), gzip.finish()?)?;
    fs::write(dir.path().join("data.tar"), tar)?;
    fs::write(dir.path().join("data.rar"), rar_bytes())?;
    let mut seven = sevenz_rust2::ArchiveWriter::create(dir.path().join("data.7z"))?;
    for (name, data) in [("folder/a", b"first"), ("folder/b", b"later")] {
        seven.push_archive_entry(sevenz_rust2::ArchiveEntry::new_file(name), Some(&data[..]))?;
    }
    seven.finish()?;
    for (ext, kind) in [
        ("rar", Format::Rar),
        ("7z", Format::Seven),
        ("tar", Format::Tar),
        ("tar.gz", Format::TarGz),
    ] {
        let catalog = archive::list(&dir.path().join(format!("data.{ext}")), &go)?;
        assert_eq!(catalog.format, kind);
        assert_eq!(catalog.entries.len(), 2);
        assert_eq!(catalog.total, 10);
        let one = dir.path().join(format!("one-{ext}"));
        archive::extract(&catalog, &[false, true], Some(&one), &go)?;
        assert!(!one.join(r"folder\a").exists());
        assert_eq!(fs::read_to_string(one.join(r"folder\b"))?, "later");
        let all = dir.path().join(format!("all-{ext}"));
        archive::extract(&catalog, &[true, true], Some(&all), &go)?;
        assert_eq!(fs::read_to_string(all.join(r"folder\a"))?, "first");
        assert_eq!(fs::read_to_string(all.join(r"folder\b"))?, "later");
    }
    Ok(())
}
