use crate::{
    archive::{self, Catalog},
    create::{self, Bundle},
    safe::{self, Member, Tick},
};
use anyhow::Result;
use pulse_ui::{self as p, Palette, Shell, eframe, egui::*};
use std::{
    cell::Cell,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

enum Reply {
    Opened(Catalog),
    Prepared(Bundle),
    Complete(String, Option<PathBuf>),
}

struct Job {
    title: &'static str,
    cancel: Arc<AtomicBool>,
    progress: Arc<p::Latest<(String, u64, u64)>>,
    last: (String, u64, u64),
    result: mpsc::Receiver<Result<Reply>>,
}

impl Job {
    fn spawn(
        ctx: &Context,
        title: &'static str,
        task: impl FnOnce(Tick<'_>) -> Result<Reply> + Send + 'static,
    ) -> Self {
        let ctx = ctx.clone();
        let progress = p::Latest::new(&ctx);
        let post = progress.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        let (send, result) = mpsc::channel();
        std::thread::spawn(move || {
            let update = Cell::new(Instant::now());
            let result = task(&|name, n, total| {
                if !name.is_empty() && update.get().elapsed() >= Duration::from_millis(50) {
                    post.post((name.to_owned(), n, total));
                    update.set(Instant::now());
                }
                !stop.load(Ordering::Relaxed)
            });
            let _ = send.send(result);
            ctx.request_repaint();
        });
        Self {
            title,
            cancel,
            progress,
            last: (String::new(), 0, 0),
            result,
        }
    }
}

struct Destination {
    selected: Vec<bool>,
    count: usize,
    size: u64,
    parent: PathBuf,
    folder: String,
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Order {
    #[default]
    Archive,
    Name,
    Largest,
}

impl Order {
    fn label(self) -> &'static str {
        match self {
            Self::Archive => "Archive order",
            Self::Name => "Path A–Z",
            Self::Largest => "Largest first",
        }
    }
}

pub struct Unpack {
    shell: Shell,
    page: usize,
    catalog: Option<Arc<Catalog>>,
    selected: Vec<bool>,
    visible: Vec<usize>,
    query: String,
    order: Order,
    destination: Option<Destination>,
    bundle: Arc<Bundle>,
    contents: bool,
    root: usize,
    compress: bool,
    job: Option<Job>,
    error: Option<String>,
    success: Option<(String, Option<PathBuf>)>,
}

impl Unpack {
    pub fn new(ctx: &Context, shell: Shell, paths: Vec<PathBuf>) -> Self {
        let mut app = Self {
            shell,
            page: 0,
            catalog: None,
            selected: vec![],
            visible: vec![],
            query: String::new(),
            order: Order::Archive,
            destination: None,
            bundle: Arc::default(),
            contents: false,
            root: 0,
            compress: true,
            job: None,
            error: None,
            success: None,
        };
        app.receive(ctx, paths);
        app
    }

    fn start(
        &mut self,
        ctx: &Context,
        title: &'static str,
        task: impl FnOnce(Tick<'_>) -> Result<Reply> + Send + 'static,
    ) {
        if self.job.is_none() {
            self.success = None;
            self.job = Some(Job::spawn(ctx, title, task));
            ctx.request_repaint();
        }
    }

    fn receive(&mut self, ctx: &Context, mut paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        let name = filename(&paths[0]).to_lowercase();
        if self.page == 0
            && paths.len() == 1
            && [
                ".zip", ".jar", ".cbz", ".7z", ".rar", ".cbr", ".tar", ".tar.gz", ".tgz",
            ]
            .iter()
            .any(|ext| name.ends_with(ext))
        {
            self.open(ctx, paths.remove(0));
        } else {
            let mut roots = self.bundle.roots.clone();
            roots.extend(paths);
            self.prepare(ctx, roots);
        }
    }

    fn browse(&mut self, ctx: &Context) {
        if let Some(path) = rfd::FileDialog::new()
            .set_title("Open archive")
            .add_filter(
                "Archives",
                &["zip", "7z", "rar", "tar", "gz", "tgz", "jar", "cbz", "cbr"],
            )
            .add_filter("All files", &["*"])
            .pick_file()
        {
            self.open(ctx, path);
        }
    }

    fn open(&mut self, ctx: &Context, path: PathBuf) {
        self.page = 0;
        self.start(ctx, "Reading archive", move |tick| {
            Ok(Reply::Opened(archive::list(&path, tick)?))
        });
    }

    fn prepare(&mut self, ctx: &Context, paths: Vec<PathBuf>) {
        self.page = 1;
        self.start(ctx, "Checking files", move |tick| {
            Ok(Reply::Prepared(create::prepare(paths, tick)?))
        });
    }

    fn save(&mut self, ctx: &Context) {
        let Some(first) = self.bundle.roots.first() else {
            return;
        };
        let name = if self.bundle.roots.len() == 1 {
            first
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned()
        } else {
            "Archive".to_owned()
        };
        let path = rfd::FileDialog::new()
            .set_title("Create a new ZIP file")
            .add_filter("ZIP archive", &["zip"])
            .set_file_name(format!("{name}.zip"))
            .save_file();
        if let Some(mut path) = path {
            if !path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"))
            {
                path.add_extension("zip");
            }
            let bundle = self.bundle.clone();
            let compress = self.compress;
            self.start(ctx, "Creating ZIP", move |tick| {
                create::write(&bundle, &path, compress, tick)?;
                Ok(Reply::Complete(
                    format!("Created {}", filename(&path)),
                    Some(path),
                ))
            });
        }
    }

    fn request_extract(&mut self, checked: Vec<bool>) {
        let Some(catalog) = &self.catalog else {
            return;
        };
        if !checked.iter().any(|&s| s) {
            return;
        }
        let folder = catalog
            .path
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let folder = if folder.to_lowercase().ends_with(".tar") {
            folder[..folder.len() - 4].to_owned()
        } else {
            folder
        };
        let selected = catalog.include_children(&checked);
        let count = selected.iter().filter(|&&s| s).count();
        let size = catalog
            .entries
            .iter()
            .zip(&selected)
            .filter_map(|(item, &on)| on.then_some(item.size))
            .sum();
        self.destination = Some(Destination {
            selected,
            count,
            size,
            parent: catalog.path.parent().unwrap().into(),
            folder,
        });
    }

    fn rebuild(&mut self) {
        let Some(catalog) = &self.catalog else {
            return;
        };
        let mut filter = p::TextFilter::new(self.query.trim());
        self.visible = catalog
            .entries
            .iter()
            .enumerate()
            .filter_map(|(i, m)| filter.matches(&m.name).then_some(i))
            .collect();
        match self.order {
            Order::Archive => (),
            Order::Name => self
                .visible
                .sort_by_cached_key(|&i| catalog.entries[i].name.to_lowercase()),
            Order::Largest => self
                .visible
                .sort_by_key(|&i| std::cmp::Reverse(catalog.entries[i].size)),
        }
    }

    fn poll(&mut self, ctx: &Context) {
        let Some(job) = &mut self.job else {
            return;
        };
        if let Some(tick) = job.progress.take() {
            job.last = tick;
        }
        if ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            job.cancel.store(true, Ordering::Relaxed);
            self.shell.notice("Cancelling. Close again after cleanup.");
        }
        let result = match job.result.try_recv() {
            Ok(answer) => answer,
            Err(mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(Duration::from_millis(150));
                return;
            }
            Err(_) => Err(anyhow::anyhow!("Archive worker stopped unexpectedly.")),
        };
        let stopped = job.cancel.load(Ordering::Relaxed);
        self.job = None;
        match result {
            Ok(Reply::Opened(catalog)) => {
                self.selected = vec![false; catalog.entries.len()];
                self.catalog = Some(Arc::new(catalog));
                self.order = Order::Archive;
                self.query.clear();
                self.rebuild();
                self.page = 0;
            }
            Ok(Reply::Prepared(bundle)) => {
                self.bundle = Arc::new(bundle);
                self.root = self.root.min(self.bundle.roots.len().saturating_sub(1));
                self.contents = false;
                self.page = 1;
            }
            Ok(Reply::Complete(text, path)) => self.success = Some((text, path)),
            Err(_) if stopped => self.shell.notice("Cancelled. No output published."),
            Err(error) => self.error = Some(format!("{error:#}")),
        }
    }

    fn feedback(&mut self, ui: &mut Ui) {
        let t = self.shell.t;
        if let Some(job) = &self.job {
            let (name, n, total) = &job.last;
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(p::section(job.title));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let stopping = job.cancel.load(Ordering::Relaxed);
                    if ui
                        .add_enabled(
                            !stopping,
                            Button::new(if stopping { "Cancelling…" } else { "Cancel" }),
                        )
                        .clicked()
                    {
                        job.cancel.store(true, Ordering::Relaxed);
                    }
                    if *total > 0 {
                        p::badge(ui, t, &format!("{:.0}%", *n as f64 / *total as f64 * 100.));
                    }
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        ui.add(Label::new(p::small(t, name)).truncate());
                    });
                });
            });
            if *total > 0 {
                p::meter(ui, t, *n as f32 / *total as f32, t.accent);
            }
        } else if let Some((message, path)) = self.success.clone() {
            ui.horizontal(|ui| {
                if p::glyph_button(ui, "\u{e711}", "Dismiss").clicked() {
                    self.success = None;
                }
                if let Some(path) = path {
                    if ui.button("Show in Explorer").clicked()
                        && let Err(e) = p::native::reveal(&path)
                    {
                        self.error = Some(e.to_string());
                    }
                    if path
                        .extension()
                        .is_some_and(|e| e.eq_ignore_ascii_case("zip"))
                        && ui.button("Open ZIP").clicked()
                    {
                        self.open(ui.ctx(), path.clone());
                    }
                    ui.add(Label::new(RichText::new(message).color(t.accent)).truncate())
                        .on_hover_text(path.display().to_string());
                } else {
                    ui.colored_label(t.accent, message);
                }
            });
        }
    }

    fn archive_page(&mut self, ui: &mut Ui) {
        let t = self.shell.t;
        let ctx = ui.ctx().clone();
        let Some(catalog) = self.catalog.clone() else {
            p::header(ui, "Open an archive", |ui| {
                if ui.button("Create ZIP").clicked() {
                    self.page = 1;
                }
            });
            p::panel(ui, t, |ui| {
                ui.vertical_centered(|ui| {
                    let space = (ui.available_height() * 0.10).clamp(12., 72.);
                    ui.add_space(space);
                    ui.label(
                        RichText::new("\u{e8b7}")
                            .font(p::symbol(46.))
                            .color(t.accent),
                    );
                    ui.label(p::section("Drop an archive here"));
                    ui.label(p::small(
                        t,
                        "Browse its contents, test files or extract only what you need.",
                    ));
                    ui.add_space(6.);
                    if p::primary(ui, t, "Choose archive")
                        .on_hover_text("Ctrl+O")
                        .clicked()
                    {
                        self.browse(&ctx);
                    }
                    ui.add_space(space);
                    ui.label(p::small(t, "ZIP       RAR       7z       TAR       TAR.GZ"));
                });
            });
            p::panel(ui, t, |ui| {
                ui.label(p::section("Extract to a new folder"));
                ui.label(p::small(t, "Existing files stay untouched. Unpack checks names and sizes, blocks links and only publishes a complete extraction."));
            });
            return;
        };
        let n = catalog.entries.len();
        p::header(ui, "Archive", |ui| {
            if p::glyph_button(ui, "\u{e711}", "Close archive").clicked() {
                self.catalog = None;
            }
            if ui.button("Open archive").clicked() {
                self.browse(&ctx);
            }
            if ui
                .add_enabled(n != 0, Button::new("Test"))
                .on_hover_text("Decode every entry without writing files")
                .clicked()
            {
                let catalog = catalog.clone();
                self.start(&ctx, "Testing archive", move |tick| {
                    archive::extract(&catalog, &vec![true; n], None, tick)?;
                    Ok(Reply::Complete(
                        format!("Test passed   ·   {n} entries decoded"),
                        None,
                    ))
                });
            }
        });
        p::panel(ui, t, |ui| {
            ui.horizontal(|ui| {
                p::badge(ui, t, catalog.format.label());
                ui.add(Label::new(p::section(filename(&catalog.path))).truncate())
                    .on_hover_text(catalog.path.display().to_string());
            });
            ui.label(p::small(
                t,
                format!(
                    "{n} entries     ·     {} archive     ·     {} unpacked",
                    p::bytes(catalog.packed),
                    p::bytes(catalog.total)
                ),
            ));
        });
        let previous = (self.query.clone(), self.order);
        ui.horizontal(|ui| {
            p::search(
                ui,
                &mut self.query,
                "Filter by path   ·   Ctrl+F",
                ui.available_width() - 242.,
            );
            if p::glyph_button(ui, "\u{e711}", "Clear search").clicked() {
                self.query.clear();
            }
            ComboBox::from_id_salt("sort")
                .width(150.)
                .selected_text(self.order.label())
                .show_ui(ui, |ui| {
                    for sort in [Order::Archive, Order::Name, Order::Largest] {
                        ui.selectable_value(&mut self.order, sort, sort.label());
                    }
                });
        });
        if previous.0 != self.query || previous.1 != self.order {
            self.rebuild();
        }
        let mut extract_one = None;
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = 3.;
            ui.horizontal(|ui| {
                let mut all =
                    !self.visible.is_empty() && self.visible.iter().all(|&i| self.selected[i]);
                if ui
                    .add(Checkbox::without_text(&mut all))
                    .on_hover_text("Select all shown  ·  Ctrl+A")
                    .changed()
                {
                    for &i in &self.visible {
                        self.selected[i] = all;
                    }
                }
                member_row(ui, t, None, false);
            });
            let height = (ui.available_height() - 52.).max(48.);
            if self.visible.is_empty() {
                ui.allocate_ui(vec2(ui.available_width(), height), |ui| {
                    ui.label(p::small(
                        t,
                        if n == 0 {
                            "The archive is empty."
                        } else {
                            "No matching entries."
                        },
                    ));
                });
            } else {
                ScrollArea::vertical()
                    .id_salt("archive")
                    .max_height(height)
                    .auto_shrink([false, false])
                    .show_rows(ui, p::ROW, self.visible.len(), |ui, range| {
                        for row in range {
                            let i = self.visible[row];
                            let item = &catalog.entries[i];
                            ui.push_id(i, |ui| {
                                ui.horizontal(|ui| {
                                    ui.add(Checkbox::without_text(&mut self.selected[i]));
                                    let response = member_row(ui, t, Some(item), self.selected[i]);
                                    if response.double_clicked() {
                                        extract_one = Some(i);
                                    } else if response.clicked() {
                                        self.selected[i] = !self.selected[i];
                                    }
                                    response.context_menu(|ui| {
                                        if ui.button("Extract this entry…").clicked() {
                                            extract_one = Some(i);
                                            ui.close();
                                        }
                                        if ui.button("Copy entry path").clicked() {
                                            ctx.copy_text(item.name.clone());
                                            ui.close();
                                        }
                                    });
                                })
                            });
                        }
                    });
            }
        });
        let chosen = self.selected.iter().filter(|&&s| s).count();
        ui.horizontal(|ui| {
            ui.add_enabled_ui(n != 0, |ui| {
                if p::primary(ui, t, "Extract all").clicked() {
                    self.request_extract(vec![true; n]);
                }
            });
            if ui
                .add_enabled(
                    chosen > 0,
                    Button::new(format!("Extract selected ({chosen})")),
                )
                .clicked()
            {
                self.request_extract(self.selected.clone());
            }
            if ui
                .add_enabled(chosen > 0, Button::new("Clear"))
                .on_hover_text("Clear all selections")
                .clicked()
            {
                self.selected.fill(false);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(p::small(t, format!("{} of {n} shown", self.visible.len())));
            });
        });
        if let Some(i) = extract_one {
            let mut selected = vec![false; n];
            selected[i] = true;
            self.request_extract(selected);
        }
    }

    fn create_page(&mut self, ui: &mut Ui) {
        let t = self.shell.t;
        let ctx = ui.ctx().clone();
        let bundle = self.bundle.clone();
        p::header(ui, "Create ZIP", |ui| {
            ui.add_enabled_ui(!bundle.entries.is_empty(), |ui| {
                if p::primary(ui, t, "Save ZIP…")
                    .on_hover_text("Ctrl+S")
                    .clicked()
                {
                    self.save(&ctx);
                }
            });
            if ui.button("Add folder").clicked()
                && let Some(folder) = rfd::FileDialog::new().pick_folder()
            {
                self.receive(&ctx, vec![folder]);
            }
            if ui.button("Add files").clicked()
                && let Some(paths) = rfd::FileDialog::new().pick_files()
            {
                self.receive(&ctx, paths);
            }
        });
        p::panel(ui, t, |ui| {
            ui.horizontal(|ui| {
                p::badge(ui, t, "ZIP");
                ui.selectable_value(&mut self.compress, true, "Deflate");
                ui.selectable_value(&mut self.compress, false, "Store only");
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(p::small(
                        t,
                        format!(
                            "{} entries   ·   {}",
                            bundle.entries.len(),
                            p::bytes(bundle.total)
                        ),
                    ));
                });
            });
            ui.label(p::small(
                t,
                if self.compress {
                    "Deflate compresses text and documents. Source files stay unchanged."
                } else {
                    "Store without compression for fast packing of images and videos."
                },
            ));
        });
        if bundle.roots.is_empty() {
            p::empty(
                ui,
                t,
                "\u{e8b7}",
                "Drop files and folders",
                "Folder contents and empty folders are included. Save to a new ZIP file when ready.",
            );
            return;
        }
        let mut remove = None;
        ui.horizontal(|ui| {
            ui.selectable_value(
                &mut self.contents,
                false,
                format!("Sources ({})", bundle.roots.len()),
            );
            ui.selectable_value(&mut self.contents, true, "ZIP contents");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if p::glyph_button(ui, "\u{e72c}", "Refresh files").clicked() {
                    self.prepare(&ctx, bundle.roots.clone());
                }
                if ui.button("Clear list").clicked() {
                    self.bundle = Arc::default();
                    self.root = 0;
                    self.success = None;
                }
                if ui
                    .add_enabled(!self.contents, Button::new("Remove"))
                    .clicked()
                {
                    remove = Some(self.root);
                }
            });
        });
        if self.contents {
            ui.spacing_mut().item_spacing.y = 3.;
            member_row(ui, t, None, false);
            ScrollArea::vertical().id_salt("contents").show_rows(
                ui,
                p::ROW,
                bundle.entries.len(),
                |ui, range| {
                    for i in range {
                        member_row(ui, t, Some(&bundle.entries[i]), false);
                    }
                },
            );
        } else {
            ScrollArea::vertical().id_salt("sources").show_rows(
                ui,
                62.,
                bundle.roots.len(),
                |ui, range| {
                    for i in range {
                        let path = &bundle.roots[i];
                        let response = p::item(
                            ui,
                            t,
                            &filename(path),
                            &path.display().to_string(),
                            self.root == i,
                        );
                        if response.clicked() || response.secondary_clicked() {
                            self.root = i;
                        }
                        response.context_menu(|ui| {
                            if ui.button("Remove from ZIP").clicked() {
                                remove = Some(i);
                                ui.close();
                            }
                            if ui.button("Copy path").clicked() {
                                ctx.copy_text(path.display().to_string());
                                ui.close();
                            }
                        });
                    }
                },
            );
        }
        if let Some(index) = remove {
            let mut paths = bundle.roots.clone();
            paths.remove(index);
            self.prepare(&ctx, paths);
        }
    }

    fn dialogs(&mut self, ctx: &Context) {
        let t = self.shell.t;
        if let Some(message) = &self.error {
            if p::dialog(ctx, t, "Could not complete the operation", |ui| {
                ScrollArea::vertical().max_height(235.).show(ui, |ui| {
                    ui.colored_label(t.danger, message);
                });
                ui.horizontal(|ui| {
                    if ui.button("Copy details").clicked() {
                        ctx.copy_text(message.clone());
                    }
                    p::primary(ui, t, "Close").clicked()
                })
                .inner
            }) {
                self.error = None;
            }
        } else if let Some(dest) = &mut self.destination {
            let mut accept = false;
            if p::dialog(ctx, t, "Extract to a new folder", |ui| {
                ui.label(format!(
                    "{} entries   ·   {}   ·   Includes selected folders’ contents",
                    dest.count,
                    p::bytes(dest.size)
                ));
                ui.horizontal(|ui| {
                    if ui.button("Choose location…").clicked()
                        && let Some(parent) = rfd::FileDialog::new()
                            .set_directory(&dest.parent)
                            .pick_folder()
                    {
                        dest.parent = parent;
                    }
                    let path = dest.parent.display().to_string();
                    ui.add(Label::new(&path).truncate()).on_hover_text(path);
                });
                ui.label(p::small(t, "New folder name"));
                ui.add(
                    TextEdit::singleline(&mut dest.folder)
                        .char_limit(255)
                        .desired_width(ui.available_width()),
                );
                let check = safe::check_name(&dest.folder);
                if let Err(error) = &check {
                    ui.colored_label(t.danger, error.to_string());
                } else {
                    ui.label(p::small(
                        t,
                        "No existing folder will be merged or replaced.",
                    ));
                    let path = dest.parent.join(&dest.folder).display().to_string();
                    ui.add(Label::new(&path).truncate()).on_hover_text(path);
                }
                ui.horizontal(|ui| {
                    ui.add_enabled_ui(check.is_ok(), |ui| {
                        accept = p::primary(ui, t, "Extract").clicked();
                    });
                    accept || ui.button("Cancel").clicked()
                })
                .inner
            }) {
                let dest = self.destination.take().unwrap();
                if accept && let Some(catalog) = self.catalog.clone() {
                    let path = dest.parent.join(dest.folder);
                    self.start(ctx, "Extracting", move |tick| {
                        archive::extract(&catalog, &dest.selected, Some(&path), tick)?;
                        Ok(Reply::Complete(
                            format!("Extracted {} entries to {}", dest.count, filename(&path)),
                            Some(path),
                        ))
                    });
                }
            }
        }
    }

    fn shortcuts(&mut self, ctx: &Context) {
        let key = |k| ctx.input_mut(|i| i.consume_key(Modifiers::CTRL, k));
        self.receive(ctx, p::dropped(ctx));
        if key(Key::O) {
            self.browse(ctx);
        }
        if key(Key::N) {
            self.page = 1;
        }
        if self.page == 0 && self.catalog.is_some() {
            if !ctx.wants_keyboard_input() && key(Key::A) {
                for &i in &self.visible {
                    self.selected[i] = true;
                }
            }
            if key(Key::E) {
                let mut selected = self.selected.clone();
                if !selected.iter().any(|&s| s) {
                    selected.fill(true);
                }
                self.request_extract(selected);
            }
        } else if self.page == 1 && key(Key::S) {
            self.save(ctx);
        }
    }
}

impl eframe::App for Unpack {
    fn update(&mut self, ctx: &Context, _: &mut eframe::Frame) {
        self.poll(ctx);
        self.shell.nav(
            ctx,
            &mut self.page,
            &[("\u{e8b7}", "Archive"), ("\u{e710}", "Create ZIP")],
            "Ctrl+O   Open\nCtrl+E   Extract",
        );
        if self.job.is_none() && self.error.is_none() && self.destination.is_none() {
            self.shortcuts(ctx);
        }
        p::body(self.shell.t).show(ctx, |ui| {
            self.feedback(ui);
            ui.add_enabled_ui(self.job.is_none(), |ui| {
                if self.page == 0 {
                    self.archive_page(ui);
                } else {
                    self.create_page(ui);
                }
            });
        });
        self.dialogs(ctx);
        self.shell.finish(ctx);
    }
}

fn filename(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

fn member_row(ui: &mut Ui, t: Palette, item: Option<&Member>, selected: bool) -> Response {
    let header = item.is_none();
    let (name, kind, packed, size) = if let Some(item) = item {
        let kind = if item.dir {
            "Folder".into()
        } else {
            Path::new(&item.name)
                .extension()
                .and_then(|ext| ext.to_str())
                .filter(|ext| ext.len() <= 7)
                .map(str::to_uppercase)
                .unwrap_or_else(|| "File".into())
        };
        (
            item.name.as_str(),
            kind,
            item.packed.map(p::bytes).unwrap_or_else(|| "—".into()),
            if item.dir {
                "—".into()
            } else {
                p::bytes(item.size)
            },
        )
    } else {
        ("Entry path", "Type".into(), "Packed".into(), "Size".into())
    };
    let response = p::row(
        ui,
        t,
        &[
            (name, 0.51, Align::Min),
            (&kind, 0.15, Align::Min),
            (&packed, 0.17, Align::Max),
            (&size, 0.17, Align::Max),
        ],
        header,
        selected,
    );
    if header {
        response
    } else {
        response.on_hover_text(name)
    }
}
