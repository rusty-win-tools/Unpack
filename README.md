# Rusty Unpack

![Rusty Unpack](docs/images/banner.svg)

[Download the latest Windows release](https://github.com/rusty-win-tools/Unpack/releases/latest)

A native Windows archive browser, extractor and ZIP creator. Unpack reads ZIP, RAR, 7z, TAR and gzip-compressed TAR using Rust libraries. No installed archiver, command-line utility, or other Rusty app is required.

## Browse and extract

- Open an archive, drop it on **Archive**, or run `.\Unpack.exe ".\Photos.7z"`. Search paths, change the sort order, and check entries. Right-click for entry actions or double-click to extract a single item. Selecting a folder includes its contents.
- **Extract selected** respects checks even when the search hides an entry. **Extract all** always extracts the whole archive. Choose a parent location and a **new** folder name. Unpack never merges into an existing folder. Use **Show in Explorer** after success.
- **Test** decodes all entries without writing files and checks the integrity information supplied by the format. Plain TAR has header checksums, not file-content checksums. Testing does not determine whether files are safe to open.

## Create ZIP

On **Create ZIP**, add files or whole folder trees, including empty folders. You can also pass several paths on the command line, for example `.\Unpack.exe ".\Notes.txt" ".\Photos"`. **Sources** shows what was added. **ZIP contents** shows the resulting names. Remove unwanted sources or refresh if the files changed.

Choose **Deflate** for compression or **Store only** to pack files without recompressing. **Save ZIP** writes to a new file. Existing output files are refused even if the Windows picker offers to replace them. Originals are never modified.

| Shortcut | Action |
| --- | --- |
| Ctrl+O | Open archive |
| Ctrl+F | Focus path filter |
| Ctrl+A | Select all shown entries outside text fields |
| Ctrl+E | Extract selection, or all if nothing is checked |
| Ctrl+N / Ctrl+S | Switch to Create ZIP / save ZIP |
| Ctrl+B | Collapse or expand the sidebar |

## Safeguards and limits

- Paths are checked before extraction and matched against the listing again when reading. Absolute paths, traversal, Windows device names and alternate streams, links, special files, and conflicting names are rejected. A blocked member rejects the archive. Use ordinary drive-letter paths, not UNC, junctions or reparse points.
- Output is staged beside the chosen destination and published only after completion with no replacement. Cancel requests are cooperative; a decoder may need to finish its current operation. A crash or power loss can leave a staging file or folder. Allow enough disk space for all selected data.
- Limits: 50,000 entries or output paths, 48 path levels, 8 MiB of entry names, 2 GiB per file, 8 GiB expanded in total, 9 GiB input or TAR stream. The new output file or folder path must fit 259 UTF-16 units. Size and expansion checks also apply while decoding. Exceptionally high expansion, large dictionaries or unusual metadata may be refused.
- ZIP supports Store, Deflate and Deflate64 reading. RAR uses a single-volume RAR 1.5–4.x/5 reader. 7z supports common codecs including LZMA and LZMA2. Encrypted, split, sparse, self-extracting and uncommon codec variants may not open. TAR paths must be UTF-8. Solid 7z and compressed TAR may require decoding unselected data. Extraction writes regular files and folders, not stored permissions, timestamps, attributes or streams.

## Privacy and build

No uploads, network services, telemetry or recent-file list. `%LOCALAPPDATA%\Unpack` contains the appearance preferences and running-instance lock. The application includes its own `pulse_ui` based on eframe/egui, native file dialogs through `rfd`, and `zip`, `rar-reader`, `sevenz-rust2`, `tar` and `flate2` for archive processing.

Build on Windows with current stable Rust (MSVC), Visual Studio C++ build tools and the Windows SDK:

```powershell
cargo test --locked
cargo run --locked
.\release.ps1
```

Use `-Architecture x64` or `-Architecture arm64` with the corresponding Rust target and MSVC tools. The tests build real archives and isolated output trees under the project directory and clean them up automatically.
