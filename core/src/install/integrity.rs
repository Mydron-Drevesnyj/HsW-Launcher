const UNKNOWN: u64 = u64::MAX;
struct Hashes {
    strong: Sha256,
    legacy: Option<sha1::Sha1>,
    size: u64,
}
impl Hashes {
    fn new(e: &Entry) -> Self {
        Self {
            strong: Sha256::new(),
            legacy: (e.algorithm == "sha1").then(sha1::Sha1::new),
            size: 0,
        }
    }
    fn update(&mut self, bytes: &[u8]) {
        self.size += bytes.len() as u64;
        self.strong.update(bytes);
        if let Some(h) = &mut self.legacy {
            h.update(bytes)
        }
    }
    fn finish(self, e: &Entry) -> Result<Entry> {
        if e.size != UNKNOWN && self.size != e.size {
            return Err("size".into());
        }
        let checksum = format!("{:x}", self.strong.finalize());
        let actual = self.legacy.map(|h| format!("{:x}", h.finalize()));
        if actual.as_ref().unwrap_or(&checksum) != &e.checksum {
            return Err("checksum".into());
        }
        Ok(Entry {
            path: e.path.clone(),
            size: self.size,
            algorithm: "sha256".into(),
            checksum,
        })
    }
}
impl Manifest {
    fn check_paths(&self) -> Result<()> {
        let mut paths = std::collections::BTreeSet::new();
        let mut total = 0u64;
        for e in &self.files {
            validate(e)?;
            if e.size != UNKNOWN {
                total = total.checked_add(e.size).ok_or("size")?;
            }
            if !paths.insert(e.path.to_lowercase()) {
                return Err("unsafe".into());
            }
        }
        if self.files.windows(2).any(|w| w[0].path >= w[1].path)
            || self.format != 1
            || self.files.is_empty()
            || self.components.is_empty()
            || total > i64::MAX as u64
        {
            return Err("manifest".into());
        }
        Ok(())
    }
    fn id(&self) -> Result<String> {
        let data = serde_json::to_vec(&(&self.components, &self.files)).map_err(|_| "manifest")?;
        Ok(format!("net-{:x}", Sha256::digest(data)))
    }
    fn verify(&self) -> Result<()> {
        if self.kit.starts_with("net-") {
            self.check_paths()?;
            if self
                .files
                .iter()
                .any(|e| e.algorithm != "sha256" || e.size == UNKNOWN)
                || self.kit != self.id()?
            {
                return Err("manifest".into());
            }
        } else if !Local::new(false).catalogue().any(|m| m == self) {
            return Err("manifest".into());
        }
        Ok(())
    }
    fn staging(&self, e: &Entry) -> String {
        if self.kit.starts_with("net-") {
            format!("file-{:x}", Sha256::digest(e.path.as_bytes()))
        } else {
            e.checksum.clone()
        }
    }
}
fn volume<'a>(mut items: impl Iterator<Item = &'a Entry>) -> Option<u64> {
    items.try_fold(0u64, |n, e| {
        if e.size == UNKNOWN {
            None
        } else {
            n.checked_add(e.size)
        }
    })
}
