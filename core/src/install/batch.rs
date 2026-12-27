// Only the coordinator modifies Job, sends UI events and commits the transaction.
use super::*;
use std::sync::{
    atomic::{AtomicU64, AtomicUsize},
    mpsc,
};
use std::time::Duration;

pub(super) const LIMIT: usize = 8;
type Sink<'a> = dyn FnMut(Option<&[u8]>) -> Result<()> + 'a;

// Both serial transfers and worker transfers use the same streaming verifier.
pub(super) fn receive(
    item: &Entry,
    path: &Path,
    cancel: &AtomicBool,
    transfer: impl FnOnce(&mut Sink<'_>) -> Result<()>,
    mut progress: impl FnMut(u64, u64),
) -> Result<Entry> {
    let mut out = fresh(path)?;
    let result = (|| {
        let mut hashes = Hashes::new(item);
        transfer(&mut |bytes| {
            if cancel.load(Ordering::Acquire) {
                return Err("cancel".into());
            }
            let old = hashes.size;
            if let Some(b) = bytes {
                if item.size != UNKNOWN && b.len() as u64 > item.size - old {
                    return Err("size".into());
                }
                out.write_all(b).map_err(io)?;
                hashes.update(b);
            } else if old != 0 {
                out.set_len(0).map_err(io)?;
                std::io::Seek::rewind(&mut out).map_err(io)?;
                hashes = Hashes::new(item);
            }
            progress(old, hashes.size);
            Ok(())
        })?;
        if cancel.load(Ordering::Acquire) {
            return Err("cancel".into());
        }
        let verified = hashes.finish(item)?;
        #[cfg(unix)]
        if item.path.starts_with("java/Zulu.jre/Contents/Home/bin/")
            || item.path.ends_with("/jspawnhelper")
        {
            use std::os::unix::fs::PermissionsExt;
            out.set_permissions(fs::Permissions::from_mode(0o755))
                .map_err(io)?;
        }
        out.sync_all().map_err(io)?;
        Ok(verified)
    })();
    drop(out);
    // Serial part is isolated and discarded by existing recovery. Parallel names
    // belong to the resume cache, so discard failed writes immediately.
    if result.is_err() && path.file_name().is_some_and(|n| n != "part") {
        let _ = fs::remove_file(path);
    }
    result
}

impl Job<'_> {
    pub(super) fn batch(
        &mut self,
        files: &[&Entry],
        stage: &'static str,
        total: Option<u64>,
    ) -> Result<()> {
        // These names were registered by register_cache before this stage. An
        // interrupted file is never trusted on restart: inspect checks size + digest.
        let source = self.source;
        let mut tasks = Vec::with_capacity(files.len());
        for &e in files {
            self.stop()?;
            let path = self.work(&source.target().staging(e))?;
            tasks.push((e, source.batch_url(e).ok_or("source")?, path));
        }
        let cancel = self.cancel;
        let halt = AtomicBool::new(false);
        let cursor = AtomicUsize::new(0);
        let bytes = AtomicU64::new(0);
        let gate = crate::http::Backoff::default();
        let width = LIMIT.min(tasks.len());
        let mut failure = None;
        let mut done = 0;
        std::thread::scope(|scope| {
            let (tx, rx) = mpsc::sync_channel(width);
            for _ in 0..width {
                let (tx, gate, tasks, cursor, halt, bytes) =
                    (tx.clone(), gate.clone(), &tasks, &cursor, &halt, &bytes);
                let worker = std::thread::Builder::new()
                    .name("hsw-fetch".into())
                    .spawn_scoped(scope, move || {
                        let mut client = crate::http::Client::default();
                        client.throttle = gate;
                        while !cancel.load(Ordering::Acquire) && !halt.load(Ordering::Acquire) {
                            let index = cursor.fetch_add(1, Ordering::Relaxed);
                            let Some((entry, url, path)) = tasks.get(index) else {
                                break;
                            };
                            let result = receive(
                                entry,
                                path,
                                halt,
                                |sink| client.get(url, &[], halt, None, sink),
                                |old, new| {
                                    if new >= old {
                                        bytes.fetch_add(new - old, Ordering::Relaxed);
                                    } else {
                                        bytes.fetch_sub(old - new, Ordering::Relaxed);
                                    }
                                },
                            );
                            if result.is_err() {
                                if !halt.swap(true, Ordering::AcqRel) {
                                    let _ = tx.send((index, result));
                                }
                                break;
                            }
                            if tx.send((index, result)).is_err() {
                                break;
                            }
                        }
                    });
                if worker.is_err() {
                    failure = Some("io".to_owned());
                    halt.store(true, Ordering::Release);
                    break;
                }
            }
            drop(tx);
            // Always drain the bounded queue before scope joins, even on failure.
            loop {
                if cancel.load(Ordering::Acquire) {
                    halt.store(true, Ordering::Release);
                }
                match rx.recv_timeout(Duration::from_millis(20)) {
                    Ok((index, result)) => {
                        let saved = result.and_then(|entry| {
                            self.stats.downloaded += 1;
                            self.stats.download_bytes += entry.size;
                            self.stats.copied += entry.size;
                            self.remember(&tasks[index].2, entry)
                        });
                        if let Err(e) = saved {
                            failure.get_or_insert(e);
                            halt.store(true, Ordering::Release);
                        } else {
                            done += 1
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                }
                if let Some(n) = total {
                    self.event(stage, percent(bytes.load(Ordering::Relaxed), n))
                }
            }
        });
        self.stop()?;
        if let Some(e) = failure {
            return Err(e);
        }
        if done != tasks.len() {
            return Err("interrupted".into());
        }
        if total.is_some() {
            self.event(stage, 100)
        }
        Ok(())
    }
}
