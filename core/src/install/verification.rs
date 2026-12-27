//! A disposable accelerator for immutable, content-addressed asset objects only.
use super::*;
#[derive(Serialize, Deserialize, PartialEq, Eq, Clone, Debug)]
pub(super) struct Stamp(u64, u64, u64, i64, i64, i64, i64);
pub(super) fn stamp(m: &fs::Metadata) -> Option<Stamp> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if m.is_file()
            && m.ino() != 0
            && m.ctime() > 0
            && m.mtime() > 0
            && (m.ctime_nsec() != 0 || m.mtime_nsec() != 0)
        {
            return Some(Stamp(
                m.dev(),
                m.ino(),
                m.len(),
                m.mtime(),
                m.mtime_nsec(),
                m.ctime(),
                m.ctime_nsec(),
            ));
        }
    }
    None
}
#[derive(Serialize, Deserialize, Default)]
pub(super) struct Cache {
    kind: String,
    // SHA-1 is the published object name. SHA-256 must also match the verified manifest.
    objects: BTreeMap<String, (Stamp, String, u64)>,
    #[serde(skip)]
    pub(super) dirty: bool,
}
const MARK: &str = "hsw-objects-1";
const FILE: &str = "verification.json";
fn day() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
        / 86400
}
impl Cache {
    pub(super) fn load(root: &Path) -> Self {
        read_json::<Self>(&root.join(FILE))
            .ok()
            .filter(|x| x.kind == MARK)
            .unwrap_or_else(|| Self {
                kind: MARK.into(),
                ..Default::default()
            })
    }
    pub(super) fn save(&mut self, root: &Path, manifest: &Manifest) -> Result<()> {
        if !self.dirty {
            return Ok(());
        }
        self.objects
            .retain(|p, (_, h, _)| manifest.get(p).is_some_and(|e| &e.checksum == h));
        let file = root.join(FILE);
        if exists(&file)? && !read_json::<Self>(&file).is_ok_and(|v| v.kind == MARK) {
            return Ok(());
        }
        let tmp = root.join(format!(".verification-{}.tmp", std::process::id()));
        let mut f = fresh(&tmp)?;
        let result = (|| {
            f.write_all(&serde_json::to_vec(self).map_err(|_| "io")?)
                .map_err(io)?;
            f.sync_all().map_err(io)?;
            drop(f);
            fs::rename(&tmp, file).map_err(io)
        })();
        if result.is_err() {
            let _ = fs::remove_file(tmp);
        }
        result
    }
    pub(super) fn matches(&self, entry: &Entry, old: &Entry, meta: &fs::Metadata) -> bool {
        let Some((s, h, when)) = self.objects.get(&entry.path) else {
            return false;
        };
        entry.algorithm == "sha1"
            && entry.path.starts_with("minecraft/assets/objects/")
            && entry.path.rsplit('/').next() == Some(&entry.checksum)
            && old.path == entry.path
            && entry.size == old.size
            && meta.len() == entry.size
            && &old.checksum == h
            && old.algorithm == "sha256"
            && day().checked_sub(*when).is_some_and(|age| age < 7)
            && stamp(meta).as_ref() == Some(s)
    }
    pub(super) fn record(&mut self, e: &Entry, meta: &fs::Metadata) {
        if let Some(s) = stamp(meta) {
            self.objects
                .insert(e.path.clone(), (s, e.checksum.clone(), day()));
            self.dirty = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::install::tests::Temp;
    #[test]
    #[cfg(unix)]
    fn replacement_with_identical_length_and_mtime() {
        let t = Temp::new();
        let p = t.0.join("object");
        fs::write(&p, b"aaa").unwrap();
        let meta = fs::metadata(&p).unwrap();
        let sha = "a".repeat(40);
        let mut e = Entry {
            algorithm: "sha1".into(),
            size: 3,
            path: format!("minecraft/assets/objects/aa/{sha}"),
            checksum: sha,
        };
        let old = Entry {
            algorithm: "sha256".into(),
            checksum: "b".repeat(64),
            ..e.clone()
        };
        let mut cache = Cache::load(&t.0);
        assert!(!cache.matches(&e, &old, &meta));
        cache.record(&old, &meta);
        assert!(cache.matches(&e, &old, &meta));
        std::thread::sleep(std::time::Duration::from_millis(2));
        fs::write(&p, b"bbb").unwrap();
        File::options()
            .write(true)
            .open(&p)
            .unwrap()
            .set_modified(meta.modified().unwrap())
            .unwrap();
        assert!(!cache.matches(&e, &old, &fs::metadata(&p).unwrap()));
        cache.objects.get_mut(&e.path).unwrap().2 = day() - 7;
        assert!(!cache.matches(&e, &old, &meta));
        e.checksum = "c".repeat(40);
        assert!(!cache.matches(&e, &old, &meta));
    }
    #[test]
    fn untrusted_index_is_not_authoritative() {
        let t = Temp::new();
        fs::write(t.0.join(FILE), "foreign").unwrap();
        let mut cache = Cache::load(&t.0);
        assert!(cache.objects.is_empty());
        cache.dirty = true;
        cache.save(&t.0, Local::new(false).target()).unwrap();
        assert_eq!(fs::read_to_string(t.0.join(FILE)).unwrap(), "foreign");
    }
}
