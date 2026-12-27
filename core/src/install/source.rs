use super::*;
use std::cell::RefCell;

pub(super) trait Source {
    fn target(&self) -> &Manifest;
    fn batch_url(&self, _: &Entry) -> Option<&str> {
        None
    }
    fn network(&self, _: &Entry) -> bool {
        false
    }
    fn transfer(
        &self,
        item: &Entry,
        cancel: &AtomicBool,
        sink: &mut dyn FnMut(Option<&[u8]>) -> Result<()>,
    ) -> Result<()>;
    fn group(&self, _: &Entry) -> &'static str {
        self.stage()
    }
    fn staged(&self, _group: &str) {}
    fn stage(&self) -> &'static str {
        "copy"
    }
}

#[derive(Deserialize)]
struct Kit {
    seeds: Vec<u8>,
    manifest: Manifest,
}
pub(super) struct Local {
    kits: Vec<Kit>,
    index: usize,
}
impl Local {
    pub fn new(b: bool) -> Self {
        Self {
            kits: serde_json::from_str(include_str!("kits.json")).expect("bundled fixtures"),
            index: usize::from(b),
        }
    }
    pub fn catalogue(&self) -> impl Iterator<Item = &Manifest> {
        self.kits.iter().map(|k| &k.manifest)
    }
    #[cfg(test)]
    pub(super) fn corrupt(&mut self) {
        self.kits[self.index].seeds[0] = 99;
    }
}
impl Source for Local {
    fn target(&self) -> &Manifest {
        &self.kits[self.index].manifest
    }
    fn transfer(
        &self,
        item: &Entry,
        _: &AtomicBool,
        sink: &mut dyn FnMut(Option<&[u8]>) -> Result<()>,
    ) -> Result<()> {
        let index = self
            .target()
            .files
            .iter()
            .position(|e| e == item)
            .ok_or("source")?;
        let buf = [self.kits[self.index].seeds[index]; CHUNK];
        let mut left = item.size;
        sink(None)?;
        while left > 0 {
            let n = left.min(CHUNK as u64);
            sink(Some(&buf[..n as usize]))?;
            left -= n;
        }
        Ok(())
    }
}

// Only trusted, complete file lists may be submitted. Never persist signed URLs.
#[derive(Deserialize)]
pub struct FilePlan {
    pub target_versions: BTreeMap<String, String>,
    pub files: Vec<Download>,
}
#[derive(Deserialize)]
pub struct Download {
    pub component: String,
    pub path: String,
    pub url: String,
    pub size: Option<u64>,
    pub sha256: Option<String>,
    pub sha1: Option<String>,
}
pub(super) struct Remote {
    pub(super) inline: BTreeMap<String, Vec<u8>>,
    pub(super) runtime: RefCell<Option<real::Tree>>,
    pub(super) real: bool,

    pub(super) client: RefCell<crate::http::Client>,
    urls: BTreeMap<String, String>,
    target: Manifest,
}
impl Remote {
    pub(super) fn empty() -> Self {
        Self {
            inline: Default::default(),
            runtime: RefCell::new(None),
            real: false,

            client: Default::default(),
            urls: Default::default(),
            target: Manifest {
                kit: String::new(),
                format: 1,
                components: Default::default(),
                files: vec![],
            },
        }
    }

    pub fn new(plan: FilePlan) -> Result<Self> {
        let mut urls = BTreeMap::new();
        let mut files = vec![];
        if plan.files.is_empty() {
            return Err("manifest".into());
        }
        for f in plan.files {
            if !plan.target_versions.contains_key(&f.component) {
                return Err("component".into());
            }
            crate::http::check(&f.url)?;
            let (algorithm, checksum) = if let Some(s) = f.sha256 {
                ("sha256", s)
            } else {
                ("sha1", f.sha1.ok_or("checksum")?)
            };
            let e = Entry {
                path: f.path,
                size: f.size.unwrap_or(UNKNOWN),
                algorithm: algorithm.into(),
                checksum: checksum.to_ascii_lowercase(),
            };
            validate(&e)?;
            urls.insert(e.path.clone(), f.url);
            files.push(e);
        }
        files.sort_by(|a, b| a.path.cmp(&b.path));
        let target = Manifest {
            format: 1,
            kit: "net-pending".into(),
            components: plan.target_versions,
            files,
        };
        target.check_paths()?;
        Ok(Self {
            urls,
            target,
            ..Self::empty()
        })
    }
}
impl Source for Remote {
    fn batch_url(&self, e: &Entry) -> Option<&str> {
        if self.real
            && self.network(e)
            && matches!(self.group(e), "assets" | "libraries" | "fabric")
        {
            self.urls.get(&e.path).map(String::as_str)
        } else {
            None
        }
    }
    fn staged(&self, group: &str) {
        // Once verified Java files are staged, keep only the archive for resume.
        if group == "javaInstall" {
            self.runtime.take();
        }
    }
    fn network(&self, e: &Entry) -> bool {
        !self.inline.contains_key(&e.path) && !e.path.starts_with("java/Zulu.jre/")
    }
    fn group(&self, e: &Entry) -> &'static str {
        let p = e.path.as_str();
        if p == "java/runtime.tar.gz" {
            return "javaGet";
        }
        if !self.real {
            return "download";
        }
        if p.starts_with("java/") {
            "javaInstall"
        } else if p.starts_with("minecraft/assets/objects/") {
            "assets"
        } else if p.starts_with("minecraft/libraries/") {
            if p.contains("/net/fabricmc/")
                || self
                    .urls
                    .get(p)
                    .is_some_and(|url| url.starts_with("https://maven.fabricmc.net/"))
            {
                "fabric"
            } else {
                "libraries"
            }
        } else {
            "client"
        }
    }

    fn target(&self) -> &Manifest {
        &self.target
    }
    fn stage(&self) -> &'static str {
        "download"
    }
    fn transfer(
        &self,
        item: &Entry,
        cancel: &AtomicBool,
        sink: &mut dyn FnMut(Option<&[u8]>) -> Result<()>,
    ) -> Result<()> {
        if let Some(data) = self.inline.get(&item.path) {
            sink(None)?;
            for chunk in data.chunks(CHUNK) {
                if cancel.load(Ordering::Acquire) {
                    return Err("cancel".into());
                }
                sink(Some(chunk))?;
            }
            return Ok(());
        }
        // Required JARs can only come from the verified, user-supplied bytes.
        if self.real && item.path.starts_with("minecraft/mods/") {
            return Err("components".into());
        }
        if let Some(rel) = item.path.strip_prefix("java/Zulu.jre/") {
            let mut file = File::open(
                self.runtime
                    .borrow()
                    .as_ref()
                    .ok_or("runtime")?
                    .dir
                    .join(rel),
            )
            .map_err(io)?;
            let mut buf = [0; CHUNK];
            sink(None)?;
            loop {
                let n = file.read(&mut buf).map_err(io)?;
                if n == 0 {
                    return Ok(());
                }
                sink(Some(&buf[..n]))?;
            }
        }
        self.client.borrow_mut().get(
            self.urls.get(&item.path).ok_or("source")?,
            &[],
            cancel,
            None,
            sink,
        )
    }
}
