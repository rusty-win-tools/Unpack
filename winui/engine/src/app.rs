use anyhow::{Context, Result, ensure};
use rusty_unpack_engine::{
    archive::{self, Catalog},
    create::{self, Bundle},
    safe::{self, Member, Tick},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    cell::Cell,
    path::{Component, Path, PathBuf, Prefix},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
enum Command {
    Open {
        path: PathBuf,
    },
    CloseArchive,
    Test,
    Prepare {
        roots: Vec<PathBuf>,
    },
    PreviewExtract {
        parent: PathBuf,
        name: String,
        all: bool,
        selected: Vec<usize>,
    },
    PreviewZip {
        parent: PathBuf,
        name: String,
        compress: bool,
    },
    Reviewed {
        id: u64,
    },
    Commit {
        id: u64,
    },
    Status,
    Cancel,
}

enum Plan {
    Extract(Arc<Catalog>, Vec<bool>),
    Zip(Arc<Bundle>, bool),
}

enum Output {
    Opened(Catalog),
    Prepared(Bundle),
    Verified,
    Written(PathBuf),
}

struct Job {
    worker: JoinHandle<Result<Output>>,
    cancel: Arc<AtomicBool>,
    progress: Arc<Mutex<(String, u64, u64)>>,
}

#[derive(Default)]
pub struct Engine {
    catalog: Option<Arc<Catalog>>,
    bundle: Option<Arc<Bundle>>,
    pending: Option<(PathBuf, Plan)>,
    revision: u64,
    job: Option<Job>,
}

impl Drop for Engine {
    fn drop(&mut self) {
        // EOF closes the window. Let the worker unwind its staging directory first.
        if let Some(job) = self.job.take() {
            job.cancel.store(true, Ordering::Relaxed);
            let _ = job.worker.join();
        }
    }
}

fn entries<'a>(items: impl IntoIterator<Item = &'a Member>) -> Vec<Value> {
    items
        .into_iter()
        .map(|m| json!({"path":m.name,"directory":m.dir,"size":m.size,"packed":m.packed}))
        .collect()
}

fn local(path: &Path) -> Result<()> {
    let mut parts = path.components();
    let Some(Component::Prefix(prefix)) = parts.next() else {
        anyhow::bail!("Choose an absolute local path.");
    };
    let Prefix::Disk(letter) = prefix.kind() else {
        anyhow::bail!("Network and device paths aren't supported.");
    };
    ensure!(
        parts.next() == Some(Component::RootDir),
        "Choose a full drive path."
    );
    for part in parts {
        ensure!(
            matches!(part, Component::Normal(_)),
            "Do not use parent traversal."
        );
        safe::check_name(part.as_os_str().to_str().context("Non-Unicode name")?)?;
    }
    let root = [u16::from(letter), 58, 92, 0];
    // Only local fixed/removable, optical and RAM drives, never mapped shares.
    let kind = unsafe { windows_sys::Win32::Storage::FileSystem::GetDriveTypeW(root.as_ptr()) };
    ensure!(
        matches!(kind, 2 | 3 | 5 | 6),
        "Use a local drive: {}",
        path.display()
    );
    Ok(())
}

impl Engine {
    pub fn handle(&mut self, request: &Value) -> Result<Value> {
        let command = serde_json::from_value(request.clone())?;
        match command {
            Command::Status => return self.status(),
            Command::Cancel => {
                if let Some(job) = &self.job {
                    job.cancel.store(true, Ordering::Relaxed);
                } else {
                    self.pending = None;
                }
                return Ok(json!(true));
            }
            Command::Reviewed { id } => {
                ensure!(id == self.revision, "Review this destination again.");
                let (_, plan) = self.pending.as_ref().context("No pending review.")?;
                let items = match plan {
                    Plan::Extract(catalog, mask) => entries(
                        catalog
                            .entries
                            .iter()
                            .zip(mask)
                            .filter_map(|(member, checked)| checked.then_some(member)),
                    ),
                    Plan::Zip(bundle, _) => entries(&bundle.entries),
                };
                return Ok(json!({"items":items}));
            }
            _ => ensure!(
                self.job.is_none(),
                "An archive operation is already running."
            ),
        }
        if matches!(
            command,
            Command::PreviewZip { .. } | Command::PreviewExtract { .. } | Command::CloseArchive
        ) {
            self.pending = None;
        }
        match command {
            Command::Open { path } => {
                local(&path)?;
                self.start(move |tick| Ok(Output::Opened(archive::list(&path, tick)?)))
            }
            Command::CloseArchive => {
                self.catalog = None;
                Ok(json!(true))
            }
            Command::Prepare { roots } => {
                ensure!(
                    roots.len() <= safe::MAX_ENTRIES,
                    "Choose at most 50,000 files or folders."
                );
                for path in &roots {
                    local(path)?;
                }
                self.start(move |tick| Ok(Output::Prepared(create::prepare(roots, tick)?)))
            }
            Command::Test => {
                let catalog = self.catalog.clone().context("Open an archive first.")?;
                self.start(move |tick| {
                    archive::extract(&catalog, &vec![true; catalog.entries.len()], None, tick)?;
                    Ok(Output::Verified)
                })
            }
            Command::PreviewExtract {
                parent,
                name,
                all,
                selected,
            } => {
                safe::check_name(&name)?;
                let catalog = self.catalog.clone().context("Open an archive first.")?;
                let mut mask = vec![all; catalog.entries.len()];
                for index in selected {
                    *mask
                        .get_mut(index)
                        .context("Stale selection. Reopen the archive.")? = true;
                }
                let mask = catalog.include_children(&mask);
                let count = mask.iter().filter(|&&on| on).count();
                let size = catalog
                    .entries
                    .iter()
                    .zip(&mask)
                    .filter_map(|(member, &on)| on.then_some(member.size))
                    .sum();
                self.preview(parent.join(name), count, size, Plan::Extract(catalog, mask))
            }
            Command::PreviewZip {
                parent,
                name,
                compress,
            } => {
                safe::check_name(&name)?;
                let mut target = parent.join(name);
                if !target
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("zip"))
                {
                    target.add_extension("zip");
                }
                let bundle = self.bundle.clone().context("Add files or folders first.")?;
                self.preview(
                    target,
                    bundle.entries.len(),
                    bundle.total,
                    Plan::Zip(bundle, compress),
                )
            }
            Command::Commit { id } => {
                ensure!(
                    id == self.revision,
                    "This preview has changed. Review it again."
                );
                let (target, plan) = self
                    .pending
                    .take()
                    .context("Preview the destination before writing.")?;
                self.start(move |tick| {
                    match plan {
                        Plan::Extract(catalog, mask) => {
                            archive::extract(&catalog, &mask, Some(&target), tick)?;
                        }
                        Plan::Zip(bundle, compress) => {
                            let current = create::prepare(bundle.roots.clone(), tick)?;
                            ensure!(current.entries == bundle.entries,
                                "A source was added, removed or changed. Refresh ZIP contents before saving.");
                            create::write(&bundle, &target, compress, tick)?
                        }
                    }
                    Ok(Output::Written(target))
                })
            }
            Command::Status | Command::Cancel | Command::Reviewed { .. } => unreachable!(),
        }
    }

    fn preview(&mut self, target: PathBuf, count: usize, size: u64, plan: Plan) -> Result<Value> {
        ensure!(count > 0, "Select at least one item.");
        local(&target)?;
        safe::new_destination(&target)?;
        self.revision += 1;
        let files = match &plan {
            Plan::Extract(catalog, mask) => catalog
                .entries
                .iter()
                .zip(mask)
                .filter(|(item, included)| **included && !item.dir)
                .count(),
            Plan::Zip(bundle, _) => bundle.entries.iter().filter(|item| !item.dir).count(),
        };
        let response =
            json!({"id":self.revision,"target":target,"count":count,"files":files,"size":size});
        self.pending = Some((target, plan));
        Ok(response)
    }

    fn start(
        &mut self,
        run: impl FnOnce(Tick<'_>) -> Result<Output> + Send + 'static,
    ) -> Result<Value> {
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        let progress = Arc::new(Mutex::new((String::new(), 0, 0)));
        let current = progress.clone();
        let worker = thread::Builder::new().spawn(move || {
            let last = Cell::new(None::<Instant>);
            run(&|path, done, total| {
                if !path.is_empty()
                    && last
                        .get()
                        .is_none_or(|t| t.elapsed() >= Duration::from_millis(80))
                    && let Ok(mut status) = current.lock()
                {
                    *status = (path.to_owned(), done, total);
                    last.set(Some(Instant::now()));
                }
                !stop.load(Ordering::Relaxed)
            })
        })?;
        self.job = Some(Job {
            worker,
            cancel,
            progress,
        });
        Ok(json!({"running":true}))
    }

    fn status(&mut self) -> Result<Value> {
        let job = self.job.as_ref().context("No operation is running.")?;
        if job.worker.is_finished() {
            return self.finish();
        }
        let progress = job
            .progress
            .lock()
            .map_err(|_| anyhow::anyhow!("Progress unavailable."))?;
        Ok(json!({"running":true,"item":progress.0,"done":progress.1,"total":progress.2}))
    }

    fn finish(&mut self) -> Result<Value> {
        let job = self.job.take().context("No operation is running.")?;
        let output = job
            .worker
            .join()
            .map_err(|_| anyhow::anyhow!("Archive worker stopped."))??;
        ensure!(
            !job.cancel.load(Ordering::Relaxed) || matches!(output, Output::Written(_)),
            "Cancelled. No new results."
        );
        Ok(match output {
            Output::Opened(catalog) => {
                self.pending = None;
                let data = json!({"running":false,"path":catalog.path,"format":catalog.format.label(),
                    "packed":catalog.packed,"size":catalog.total,"items":entries(&catalog.entries)});
                self.catalog = Some(Arc::new(catalog));
                data
            }
            Output::Prepared(bundle) => {
                self.pending = None;
                let data = json!({"running":false,"roots":bundle.roots,"size":bundle.total,
                    "items":entries(&bundle.entries)});
                self.bundle = Some(Arc::new(bundle));
                data
            }
            Output::Verified => json!({"running":false}),
            Output::Written(target) => json!({"running":false,"target":target}),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn preview_is_required_and_expands_checked_folders() -> Result<()> {
        let root = tempfile::tempdir_in(std::env::current_dir()?)?;
        let parent = root.path();
        let folder = parent.join("Photos");
        fs::create_dir(&folder)?;
        fs::write(folder.join("one.txt"), "one")?;
        fs::write(parent.join("two.txt"), "two")?;
        let mut engine = Engine::default();
        engine.handle(&json!({"op":"prepare","roots":[folder,parent.join("two.txt")]}))?;
        engine.finish()?;
        assert!(engine.handle(&json!({"op":"commit","id":0})).is_err());
        let zip = parent.join("new.zip");
        let plan = engine
            .handle(&json!({"op":"previewZip","parent":parent,"name":"new","compress":true}))?;
        assert_eq!(plan["target"], json!(zip));
        assert!(!zip.exists());
        engine.handle(&json!({"op":"commit","id":plan["id"]}))?;
        engine.finish()?;
        engine.handle(&json!({"op":"open","path":zip}))?;
        assert_eq!(engine.finish()?["items"].as_array().unwrap().len(), 3);
        engine.handle(&json!({"op":"test"}))?;
        engine.finish()?;
        let plan = engine.handle(
            &json!({"op":"previewExtract","parent":parent,"name":"out","all":false,"selected":[0]}),
        )?;
        assert_eq!(plan["count"], 2);
        assert_eq!(plan["size"], 3);
        engine.handle(&json!({"op":"test"}))?;
        engine.finish()?;
        engine.handle(&json!({"op":"prepare","roots":[parent.join("not-here")]}))?;
        assert!(engine.finish().is_err());
        let reviewed = engine.handle(&json!({"op":"reviewed","id":plan["id"]}))?;
        assert_eq!(reviewed["items"].as_array().unwrap().len(), 2);
        assert_eq!(reviewed["items"][1]["path"], "Photos/one.txt");
        assert!(!parent.join("out").exists());
        engine.handle(&json!({"op":"commit","id":plan["id"]}))?;
        engine.finish()?;
        assert_eq!(
            fs::read_to_string(parent.join(r"out\Photos\one.txt"))?,
            "one"
        );
        assert!(!parent.join(r"out\two.txt").exists());
        engine.handle(&json!({"op":"closeArchive"}))?;
        assert!(engine.handle(&json!({"op":"test"})).is_err());
        Ok(())
    }

    #[test]
    fn cancelling_a_new_source_scan_preserves_the_reviewed_zip() -> Result<()> {
        let root = tempfile::tempdir_in(std::env::current_dir()?)?;
        let first = root.path().join("first.txt");
        let second = root.path().join("second.txt");
        fs::write(&first, "first")?;
        fs::write(&second, "second")?;
        let mut engine = Engine::default();
        engine.handle(&json!({"op":"prepare","roots":[first]}))?;
        engine.finish()?;
        let plan = engine.handle(
            &json!({"op":"previewZip","parent":root.path(),"name":"out","compress":false}),
        )?;
        engine.handle(&json!({"op":"prepare","roots":[second]}))?;
        engine.handle(&json!({"op":"cancel"}))?;
        assert!(engine.finish().is_err());
        let retained = engine.handle(&json!({"op":"reviewed","id":plan["id"]}))?;
        assert_eq!(retained["items"][0]["path"], "first.txt");
        assert!(!root.path().join("out.zip").exists());
        Ok(())
    }

    #[test]
    fn new_files_after_review_require_a_new_manifest_and_approval() -> Result<()> {
        let root = tempfile::tempdir_in(std::env::current_dir()?)?;
        let folder = root.path().join("folder");
        fs::create_dir(&folder)?;
        fs::write(folder.join("one.txt"), "one")?;
        let mut engine = Engine::default();
        engine.handle(&json!({"op":"prepare","roots":[folder]}))?;
        engine.finish()?;
        let plan = engine.handle(
            &json!({"op":"previewZip","name":"new.zip","parent":root.path(),"compress":false}),
        )?;
        fs::write(folder.join("late.txt"), "late")?;
        engine.handle(&json!({"op":"commit","id":plan["id"]}))?;
        assert!(engine.finish().is_err());
        assert!(!root.path().join("new.zip").exists());
        assert!(
            engine
                .handle(&json!({"op":"reviewed","id":plan["id"]}))
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn invalid_or_superseded_plans_and_late_arrivals_do_not_write() -> Result<()> {
        let root = tempfile::tempdir_in(std::env::current_dir()?)?;
        let parent = root.path();
        let source = parent.join("input");
        fs::write(&source, "text")?;
        let mut engine = Engine::default();
        engine.handle(&json!({"op":"prepare","roots":[source]}))?;
        engine.finish()?;
        let preview =
            |name: &str| json!({"op":"previewZip","name":name,"parent":parent,"compress":false});
        assert!(engine.handle(&preview(r"..\outside.zip")).is_err());
        let plan = engine.handle(&preview("discard.zip"))?;
        engine.handle(&preview("second.zip"))?;
        assert!(
            engine
                .handle(&json!({"op":"commit","id":plan["id"]}))
                .is_err()
        );
        let plan = engine.handle(&preview("second.zip"))?;
        let target = parent.join("second.zip");
        fs::write(&target, "keep")?;
        engine.handle(&json!({"op":"commit","id":plan["id"]}))?;
        assert!(engine.finish().is_err());
        assert_eq!(fs::read_to_string(&target)?, "keep");
        assert!(!parent.join("discard.zip").exists());
        Ok(())
    }
}
