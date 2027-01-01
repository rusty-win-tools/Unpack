<p align="center"><img src="docs/images/banner.svg" width="100%" alt="Rusty Unpack: Browse and extract ZIP, RAR, 7z and TAR archives"></p>
<h1 align="center"><img src="docs/images/icon.svg" width="40" height="40" align="middle" alt=""> Rusty Unpack</h1>
<p align="center">
  <a href="https://github.com/rusty-win-tools/Unpack/actions/workflows/windows.yml"><img src="https://github.com/rusty-win-tools/Unpack/actions/workflows/windows.yml/badge.svg?branch=main" alt="Windows CI and release"></a>
  <a href="https://github.com/rusty-win-tools/Unpack/actions/workflows/security.yml"><img src="https://github.com/rusty-win-tools/Unpack/actions/workflows/security.yml/badge.svg?branch=main" alt="Repository security"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue" alt="MIT license"></a>
</p>
<p align="center"><a href="#windows-downloads">Install</a> &middot; <a href="#browse-and-extract">Browse and extract</a> &middot; <a href="#privacy-and-build">Build</a> &middot; <a href="https://github.com/rusty-win-tools/Unpack/blob/main/docs/images/icon.ico?raw=true">Windows icon</a></p>

A native Windows archive browser, extractor and ZIP creator. Unpack reads ZIP, RAR, 7z, TAR and gzip-compressed TAR using Rust libraries. No installed archiver, command-line utility, or other Rusty app is required.

## Windows downloads

Choose the download that matches **Settings > System > About > System type**. No GitHub account is required.

| Your PC | Installer | Portable |
| --- | --- | --- |
| Intel or AMD (x64) | [Install x64](https://github.com/rusty-win-tools/Unpack/releases/latest/download/Unpack-windows-x64.msi) | [x64 ZIP](https://github.com/rusty-win-tools/Unpack/releases/latest/download/Unpack-windows-x64.zip) |
| Windows on Arm (ARM64) | [Install ARM64](https://github.com/rusty-win-tools/Unpack/releases/latest/download/Unpack-windows-arm64.msi) | [ARM64 ZIP](https://github.com/rusty-win-tools/Unpack/releases/latest/download/Unpack-windows-arm64.zip) |

- **Installer:** Close the app before updating. Run the MSI, then open **Rusty Unpack** from Start. It installs for your account only. Uninstall in **Settings > Apps** without removing your data or portable copies.
- **Portable:** Extract the **entire ZIP** into a new folder and run `Unpack.exe`. Keep `rusty-unpack-engine.exe`, the runtime, resources and subfolders together.

Both formats contain the WinUI 3 app, its local Rust engine, .NET and the Windows App SDK.
`Unpack.exe` alone is not a portable copy. To check the download in PowerShell, run
`Get-FileHash .\Unpack-windows-x64.msi -Algorithm SHA256`, replacing the filename with your MSI or ZIP.
Compare the hash with the entry in [SHA256SUMS.txt](https://github.com/rusty-win-tools/Unpack/releases/latest/download/SHA256SUMS.txt) from the same release.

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

## App updates

**App updates > Check for updates** compares this copy with the latest stable release on GitHub.
Turn on **Check automatically** for daily checks while the app is open and an in-app notice for each new version.
Checks are optional and off by default. They request only this app's public release address, never upload
your files or install anything. Check preferences and results are saved locally.

## Worksets and offline guide

Open **Worksets** from the sidebar or press **Ctrl+Alt+J**. Search page names,
saved worksets and the built-in guide. Press Enter to open the first matching page.
Choose **Build**, add pages in the order you use them, rearrange the steps and
save a named workset. Reopen it under **Saved** and choose a step to go there.
Press **Ctrl+Alt+J** again to pick up at the next step. A step changes the view;
it never automatically runs a command. Up to 24 worksets are stored locally in
`worksets.txt` alongside appearance settings.

To reuse inputs, drop them into the app first. **Attach last drop** adds up to
64 local paths to a draft. Saving records the paths in plain text, not the files
or unsaved changes. Review the list and use **Open inputs in this view** to send
it through the normal drop handler. Existing format and item limits still apply.
Removing a workset never removes source files.

## WinUI 3 and local builds

The Windows downloads use WinUI 3 and a local Rust engine. Settings and
Worksets live in `%LOCALAPPDATA%\Rusty\Unpack.WinUI`, separate from the classic app.

For a framework-dependent build, use the .NET 10 SDK, Windows App Runtime 2, stable Rust
for MSVC, Visual C++ tools and the Windows SDK:

```powershell
dotnet build .\winui\RustyUnpack.csproj -c Release -r win-x64 -p:Platform=x64
cargo test --locked --release --manifest-path .\winui\engine\Cargo.toml
```

Open `Unpack.exe` in the build output. Keep `rusty-unpack-engine.exe` and
the other output files beside it. Press **Ctrl+Alt+J** for Worksets and help.

For a self-contained build, run `.\release.ps1` from the repository root.
It checks the Rust engine, publishes the WinUI project and verifies the ZIP
under `dist`. The root Cargo project also contains the classic interface.
GitHub Actions builds x64 and ARM64, checks the installers against the ZIPs,
and publishes both formats and checksums only for the PR merge at the tip of `main`.

## Privacy and build

No uploads, network services, telemetry or recent-file list. `%LOCALAPPDATA%\Rusty\Unpack.WinUI` contains the appearance preferences and running-instance lock. The application includes its own `pulse_ui` based on eframe/egui, native file dialogs through `rfd`, and `zip`, `rar-reader`, `sevenz-rust2`, `tar` and `flate2` for archive processing.

Build on Windows with current stable Rust (MSVC), Visual Studio C++ build tools and the Windows SDK:

```powershell
cargo test --locked
cargo run --locked
.\release.ps1
```

Use `-Architecture x64` or `-Architecture arm64` with the corresponding Rust target and MSVC tools. The tests build real archives and isolated output trees under the project directory and clean them up automatically.

### Build the Windows installer

From the repository root in PowerShell 7.3 or later, with the .NET 10 SDK:

```powershell
.\release.ps1 -Architecture x64
.\installer\build.ps1 -Architecture x64
```

Use `arm64` in both commands for Windows on Arm. The installer script restores WiX 5.0.2
in a temporary folder and checks every installed file against the ZIP before writing
the MSI to `dist`.
