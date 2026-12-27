pub(crate) mod auth;
mod batch;
pub(crate) mod game;
#[cfg(test)]
mod network_tests;
mod real;
mod source;
mod verification;
use source::Remote;
pub use source::{Download, FilePlan};
include!("integrity.rs");
#[cfg(test)]
mod tests;
mod transaction;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use source::{Local, Source};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};
use transaction::*;
type Result<T> = std::result::Result<T, String>;
const CHUNK: usize = 65536;
const TEMP: &str = "temp/hsw-v1";
const RECORD: &str = "manifest.json";

#[derive(Serialize, Deserialize, PartialEq, Debug, Clone)]
#[serde(deny_unknown_fields)]
struct Entry {
    path: String,
    size: u64,
    algorithm: String,
    checksum: String,
}
#[derive(Serialize, Deserialize, PartialEq, Debug, Clone)]
#[serde(deny_unknown_fields)]
struct Manifest {
    format: u32,
    kit: String,
    components: BTreeMap<String, String>,
    files: Vec<Entry>,
}
impl Manifest {
    fn get(&self, path: &str) -> Option<&Entry> {
        if self.kit.starts_with("net-") {
            return self
                .files
                .binary_search_by(|e| e.path.as_str().cmp(path))
                .ok()
                .map(|i| &self.files[i]);
        }
        self.files.iter().find(|e| e.path == path)
    }
}

#[derive(Default, Debug, Serialize)]
struct Stats {
    cached: u64,
    opened: u64,
    read_bytes: u64,
    sha1_count: u64,
    sha256_count: u64,
    open_ns: u128,
    read_ns: u128,
    hash_ns: u128,
    attr_ns: u128,
    downloaded: u64,
    download_bytes: u64,
    check_ms: u128,
    stage_ms: u128,
    commit_ms: u128,
    checked: u64,
    kept: u64,
    reused: u64,
    copied: u64,
    repaired: u64,
    removed: u64,
}
struct Job<'a> {
    cache: Option<verification::Cache>,
    root: &'a Path,
    source: &'a dyn Source,
    cancel: &'a AtomicBool,
    emit: &'a mut dyn FnMut(&str, i32),
    last: (&'static str, i32),
    stats: Stats,
    verified: BTreeMap<PathBuf, (Entry, std::time::SystemTime)>,
    last_post: std::time::Instant,
    #[cfg(test)]
    fault: &'static str,
}
impl<'a> Job<'a> {
    fn new(
        root: &'a Path,
        source: &'a dyn Source,
        cancel: &'a AtomicBool,
        emit: &'a mut dyn FnMut(&str, i32),
    ) -> Self {
        Self {
            root,
            source,
            cancel,
            emit,
            last: ("", -1),
            stats: Stats::default(),
            cache: None,
            verified: BTreeMap::new(),
            last_post: std::time::Instant::now(),
            #[cfg(test)]
            fault: "",
        }
    }
    fn event(&mut self, stage: &'static str, pct: i32) {
        // Preserve phase boundaries and final results, coalesce fast byte updates.
        if !cfg!(test)
            && stage == self.last.0
            && pct < 100
            && self.last_post.elapsed().as_millis() < 33
        {
            return;
        }
        if self.last != (stage, pct) {
            self.last_post = std::time::Instant::now();
            self.last = (stage, pct);
            (self.emit)(stage, pct);
        }
    }
    fn stop(&self) -> Result<()> {
        if self.cancel.load(Ordering::Acquire) {
            Err("cancel".into())
        } else {
            Ok(())
        }
    }

    // All paths come from a trusted catalogue. Reject links at every level,
    // including broken links, before inspecting or changing the tree.
    fn path(&self, rel: &str) -> Result<PathBuf> {
        metadata(self.root)?;
        let mut p = self.root.to_owned();
        for part in rel.split('/') {
            if part.is_empty() || matches!(part, "." | "..") || part.contains(['\\', ':']) {
                return Err("unsafe".into());
            }
            p.push(part);
            metadata(&p)?;
        }
        Ok(p)
    }
    fn work(&self, name: &str) -> Result<PathBuf> {
        self.path(&format!("{TEMP}/{name}"))
    }
    fn installed(&self) -> Result<Option<Manifest>> {
        let file = self.path(RECORD)?;
        if !exists(&file)? {
            return Ok(None);
        }
        let m: Manifest = read_json(&file)?;
        m.verify().map_err(|_| "manifest")?;
        Ok(Some(m))
    }
    fn inspect(
        &mut self,
        entry: &Entry,
        path: &Path,
        progress: Option<(u64, u64)>,
        interrupt: bool,
    ) -> Result<bool> {
        let Some(meta) = metadata(path)? else {
            return Ok(false);
        };
        if !meta.is_file() {
            return Err(format!("conflict|{}", entry.path));
        }
        if entry.size != UNKNOWN && meta.len() != entry.size {
            return Ok(false);
        }
        if entry.path.starts_with("java/Zulu.jre/Contents/Home/bin/")
            || entry.path == "java/Zulu.jre/Contents/Home/lib/jspawnhelper"
        {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if meta.permissions().mode() & 0o111 == 0 {
                    return Ok(false);
                }
            }
        }
        if self
            .verified
            .get(path)
            .is_some_and(|(e, t)| e == entry && meta.modified().ok() == Some(*t))
        {
            return Ok(true);
        }
        let now = std::time::Instant::now();
        let mut f = File::open(path).map_err(io)?;
        self.stats.open_ns += now.elapsed().as_nanos();
        self.stats.opened += 1;
        self.stats.sha1_count += u64::from(entry.algorithm == "sha1");
        self.stats.sha256_count += 1;
        let mut hash = Hashes::new(entry);
        let mut buf = [0; CHUNK];
        let mut n = 0;
        loop {
            if interrupt {
                self.stop()?
            }
            let now = std::time::Instant::now();
            let len = f.read(&mut buf).map_err(io)?;
            self.stats.read_ns += now.elapsed().as_nanos();
            self.stats.read_bytes += len as u64;
            if len == 0 {
                break;
            }
            let now = std::time::Instant::now();
            hash.update(&buf[..len]);
            self.stats.hash_ns += now.elapsed().as_nanos();
            n += len as u64;
            if let Some((done, total)) = progress {
                self.event("check", percent(done + n, total));
            }
        }
        match hash.finish(entry) {
            Ok(v) => {
                if verification::stamp(&meta) != verification::stamp(&f.metadata().map_err(io)?) {
                    return Err("changed".into());
                }
                self.remember(path, v)?;
                Ok(true)
            }
            Err(_) => Ok(false),
        }
    }
    fn plan(&mut self, old: Option<&Manifest>, target: &Manifest) -> Result<Plan> {
        let mut plan = Plan {
            from: old.map(|m| m.kit.clone()),
            to: target.kit.clone(),
            changes: vec![],
        };
        let total = volume(target.files.iter());
        let mut done = 0;
        self.event("check", total.map_or(-1, |_| 0));
        for e in &target.files {
            self.stop()?;
            let now = std::time::Instant::now();
            let p = self.path(&e.path)?;
            let meta = metadata(&p)?;
            self.stats.attr_ns += now.elapsed().as_nanos();
            let present = meta.is_some();
            let prev = old.and_then(|m| m.get(&e.path));
            if present && prev.is_none() {
                return Err(format!("conflict|{}", e.path));
            }
            self.stats.checked += 1;
            let hit = prev.zip(meta.as_ref()).filter(|(old, m)| {
                self.cache
                    .as_ref()
                    .is_some_and(|cache| cache.matches(e, old, m))
            });
            if let Some((previous, attr)) = hit {
                self.verified
                    .insert(p.clone(), (previous.clone(), attr.modified().map_err(io)?));
                self.stats.cached += 1;
                self.stats.kept += 1;
            } else if self.inspect(e, &p, total.map(|n| (done, n)), true)? {
                if e.path.starts_with("minecraft/assets/objects/") {
                    if let (Some(cache), Some(attr), Some((verified, _))) =
                        (&mut self.cache, meta, self.verified.get(&p))
                    {
                        cache.record(verified, &attr);
                    }
                }
                self.stats.kept += 1;
            } else {
                if prev == Some(e)
                    || (prev.is_some()
                        && (e.size == UNKNOWN || e.algorithm == "sha1")
                        && old.is_some_and(|m| m.components == target.components))
                {
                    self.stats.repaired += 1
                }
                plan.changes.push(Change {
                    path: e.path.clone(),
                    backup: present,
                });
            }
            if let Some(n) = total {
                done += e.size;
                self.event("check", percent(done, n))
            }
        }
        if let Some(m) = old {
            for e in &m.files {
                if target.get(&e.path).is_some() {
                    continue;
                }
                let p = self.path(&e.path)?;
                if !exists(&p)? {
                    continue;
                }
                if !self.inspect(e, &p, None, true)? {
                    return Err(format!("conflict|{}", e.path));
                }
                plan.changes.push(Change {
                    path: e.path.clone(),
                    backup: true,
                });
                self.stats.removed += 1;
            }
        }
        self.stop()?;
        if total.is_some() {
            self.event("check", 100);
        }
        Ok(plan)
    }

    fn stage(&mut self, files: &[&Entry]) -> Result<()> {
        if files.is_empty() {
            return Ok(());
        }
        let total = volume(files.iter().copied());
        let stage = self.source.group(files[0]);
        let baseline = self.stats.copied;
        self.event(stage, total.map_or(-1, |_| 0));
        if files.len() > 1 && files.iter().all(|e| self.source.batch_url(e).is_some()) {
            return self.batch(files, stage, total);
        }
        for item in files {
            self.stop()?;
            let partial = self.work("part")?;
            let src = self.source;
            let cancel = self.cancel;
            let verified = batch::receive(
                item,
                &partial,
                cancel,
                |sink| src.transfer(item, cancel, sink),
                |_, bytes| {
                    if bytes == 0 {
                        return;
                    }
                    if let Some(n) = total {
                        self.event(stage, percent(self.stats.copied - baseline + bytes, n))
                    }
                },
            )?;
            let path = self.work(&src.target().staging(item))?;
            fs::rename(partial, &path).map_err(io)?;
            if self.source.network(item) {
                self.stats.downloaded += 1;
                self.stats.download_bytes += verified.size;
            }
            self.stats.copied += verified.size;
            self.remember(&path, verified)?;
        }
        if total.is_some() {
            self.event(stage, 100);
        }
        Ok(())
    }
    fn remember(&mut self, path: &Path, entry: Entry) -> Result<()> {
        let m = fs::metadata(path).map_err(io)?;
        self.verified
            .insert(path.to_owned(), (entry, m.modified().map_err(io)?));
        Ok(())
    }
    fn normalize(&self, target: &mut Manifest, plan: &mut Plan) -> Result<()> {
        if target.kit != "net-pending" {
            return Ok(());
        }
        let changed: std::collections::HashSet<_> =
            plan.changes.iter().map(|c| c.path.as_str()).collect();
        for e in &mut target.files {
            let file = if changed.contains(e.path.as_str()) {
                self.work(&self.source.target().staging(e))?
            } else {
                self.path(&e.path)?
            };
            *e = self.verified.get(&file).ok_or("checksum")?.0.clone();
        }
        target.kit = target.id()?;
        plan.to = target.kit.clone();
        Ok(())
    }

    fn run(&mut self, startup: bool) -> Result<()> {
        if let Some(m) = metadata(self.root)? {
            if !m.is_dir() {
                return Err("unsafe".into());
            }
        } else if startup {
            return Ok(());
        } else {
            fs::create_dir(self.root).map_err(io)?
        }
        self.recover()?;
        let previous = self.installed()?;
        if startup {
            return Ok(());
        }
        self.event("updates", -1);
        let target = self.source.target();
        for e in &target.files {
            validate(e)?;
        }
        if previous.as_ref().is_some_and(|m| m.kit.starts_with("net-"))
            && !target.kit.starts_with("net-")
        {
            return Err("source".into());
        }
        let started = std::time::Instant::now();
        let mut plan = self.plan(previous.as_ref(), target)?;
        self.stats.check_ms = started.elapsed().as_millis();
        let mut final_target = target.clone();
        if plan.changes.is_empty() {
            self.normalize(&mut final_target, &mut plan)?;
        }
        if plan.changes.is_empty() && previous.as_ref() == Some(&final_target) {
            return self.clean();
        }
        let mut files = Vec::new();
        let mut needed = 1024u64 * 1024;
        let cache = self.cache()?;
        for c in &plan.changes {
            if c.backup {
                needed = needed.saturating_add(fs::metadata(self.path(&c.path)?).map_err(io)?.len())
            }
            if let Some(e) = target.get(&c.path) {
                let name = target.staging(e);
                let staged = self.work(&name)?;
                if target.kit.starts_with("net-") && !cache.contains(&name) && exists(&staged)? {
                    return Err("journal".into());
                }
                if self.inspect(e, &staged, None, true)? {
                    self.stats.reused += 1
                } else {
                    if e.size != UNKNOWN {
                        needed = needed.saturating_add(e.size);
                    }
                    // Only remove a failed cache entry with recorded ownership.
                    if cache.contains(&name) && exists(&staged)? {
                        fs::remove_file(&staged).map_err(io)?;
                    }
                    files.push(e);
                }
            }
        }
        let available = fs2::available_space(self.root).map_err(io)?;
        #[cfg(test)]
        let available = if self.fault == "space" { 0 } else { available };
        if available < needed {
            return Err(format!("space|{needed}|{available}"));
        }
        self.stop()?;
        self.start_work()?;
        let started = std::time::Instant::now();
        self.register_cache(target, &files)?;
        for stage in [
            "copy",
            "download",
            "javaInstall",
            "client",
            "libraries",
            "assets",
            "fabric",
        ] {
            let batch: Vec<_> = files
                .iter()
                .copied()
                .filter(|e| self.source.group(e) == stage)
                .collect();
            self.stage(&batch)?;
            self.source.staged(stage);
        }
        self.normalize(&mut final_target, &mut plan)?;
        self.stop()?;
        self.stats.stage_ms = started.elapsed().as_millis();
        let started = std::time::Instant::now();
        self.apply(&plan, &final_target)?;
        self.stats.commit_ms = started.elapsed().as_millis();
        Ok(())
    }
}

fn validate(e: &Entry) -> Result<()> {
    if ![
        "minecraft/assets/",
        "minecraft/libraries/",
        "minecraft/versions/",
        "minecraft/mods/",
        "java/",
    ]
    .iter()
    .any(|s| e.path.starts_with(s))
        || !matches!(
            (e.algorithm.as_str(), e.checksum.len()),
            ("sha1", 40) | ("sha256", 64)
        )
        || !e.checksum.bytes().all(|b| b.is_ascii_hexdigit())
        || e.path.split('/').any(|s| {
            s.is_empty()
                || s.chars().any(char::is_control)
                || s == "."
                || s == ".."
                || s.contains(['\\', ':'])
        })
    {
        return Err("unsafe".into());
    }
    Ok(())
}
fn percent(n: u64, total: u64) -> i32 {
    ((n as u128 * 100 / total.max(1) as u128) as u64).min(99) as i32
}
fn io(e: std::io::Error) -> String {
    if e.kind() == std::io::ErrorKind::StorageFull {
        "diskFull"
    } else {
        "io"
    }
    .into()
}
fn metadata(p: &Path) -> Result<Option<fs::Metadata>> {
    match p.symlink_metadata() {
        Ok(m) if m.is_symlink() => Err("unsafe".into()),
        Ok(m) => Ok(Some(m)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(io(e)),
    }
}
fn exists(p: &Path) -> Result<bool> {
    Ok(metadata(p)?.is_some())
}
fn fresh(p: &Path) -> Result<File> {
    File::create_new(p).map_err(io)
}
fn read_json<T: serde::de::DeserializeOwned>(p: &Path) -> Result<T> {
    if !metadata(p)?.is_some_and(|m| m.is_file() && m.len() <= 32 * 1024 * 1024) {
        return Err("manifest".into());
    }
    serde_json::from_slice(&fs::read(p).map_err(io)?).map_err(|_| "manifest".into())
}

use std::ffi::{c_char, CStr, CString};
static RUNNING: AtomicBool = AtomicBool::new(false);
static CANCEL: AtomicBool = AtomicBool::new(false);

#[no_mangle]
pub extern "C" fn hsw_cancel() {
    CANCEL.store(true, Ordering::Release)
}
#[no_mangle]
pub extern "C" fn hsw_begin() -> bool {
    if RUNNING
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return false;
    }
    CANCEL.store(false, Ordering::Release);
    true
}

/// Called once on the worker after hsw_begin. The callback borrows each stage name.
#[no_mangle]
pub unsafe extern "C" fn hsw_prepare(
    root: *const c_char,
    op: i32,
    callback: extern "C" fn(*const c_char, i32),
) -> *mut c_char {
    let mut emit = |name: &str, pct: i32| {
        if let Ok(stage) = CString::new(name) {
            callback(stage.as_ptr(), pct)
        }
    };
    let source = Local::new(false);
    let result = (|| -> Result<_> {
        let path = CStr::from_ptr(root).to_str().map_err(|_| "unsafe")?;

        if op == 1 || op == 4 {
            let result = game::run(Path::new(path), op == 4, &mut emit);
            game::session::log(
                serde_json::json!({"event":"result","status":result.as_ref().unwrap_or_else(|e|e).split('|').next()}),
            );
            return result;
        }
        let mut job = Job::new(Path::new(path), &source, &CANCEL, &mut emit);
        if op != 0 {
            return Err("request".into());
        }
        job.run(op == 0)?;
        if CANCEL.load(Ordering::Acquire) {
            return Err("cancel".into());
        }
        Ok(real::current(Path::new(path)).unwrap_or_else(|| "idle".into()))
    })();
    RUNNING.store(false, Ordering::Release);
    CString::new(result.unwrap_or_else(|e| e))
        .unwrap()
        .into_raw()
}
