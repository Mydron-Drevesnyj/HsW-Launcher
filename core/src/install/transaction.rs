use super::*;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Change {
    pub path: String,
    pub backup: bool,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Plan {
    pub from: Option<String>,
    pub to: String,
    pub changes: Vec<Change>,
}

fn write(path: &Path, obj: &impl Serialize) -> Result<()> {
    let bytes = serde_json::to_vec(obj).map_err(|_| "manifest")?;
    if bytes.len() > 32 * 1024 * 1024 {
        return Err("manifest".into());
    }
    let mut f = fresh(path)?;
    f.write_all(&bytes).map_err(io)?;
    f.sync_all().map_err(io)
}
fn remove(path: &Path) -> Result<()> {
    if exists(path)? {
        fs::remove_file(path).map_err(io)?
    }
    Ok(())
}
impl Job<'_> {
    pub(super) fn start_work(&self) -> Result<()> {
        let dir = self.path(TEMP)?;
        if !exists(&dir)? {
            fs::create_dir_all(&dir).map_err(io)?;
            write(&self.work("receiving")?, &"hsw-staging-v1")?;
        }
        Ok(())
    }
    pub(super) fn cache(&self) -> Result<std::collections::BTreeSet<String>> {
        let p = self.work("cache.json")?;
        if !exists(&p)? {
            return Ok(Default::default());
        }
        let cache: std::collections::BTreeSet<String> = read_json(&p)?;
        if !cache.iter().all(|k| {
            k.strip_prefix("file-")
                .is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        }) {
            return Err("journal".into());
        }
        Ok(cache)
    }
    pub(super) fn register_cache(&self, m: &Manifest, files: &[&Entry]) -> Result<()> {
        if !m.kit.starts_with("net-") || files.is_empty() {
            return Ok(());
        }
        let mut cache = self.cache()?;
        for e in files {
            let key = m.staging(e);
            if cache.insert(key.clone()) && exists(&self.work(&key)?)? {
                return Err("journal".into());
            }
        }
        let tmp = self.work("draft")?;
        write(&tmp, &cache)?;
        fs::rename(tmp, self.work("cache.json")?).map_err(io)
    }
    // Remove only names in the staging namespace that have a known purpose.
    pub(super) fn clean(&self) -> Result<()> {
        let dir = self.path(TEMP)?;
        if !exists(&dir)? {
            return Ok(());
        }
        for key in self.cache()? {
            remove(&self.work(&key)?)?
        }
        remove(&self.work("cache.json")?)?;
        for m in Local::new(false).catalogue() {
            for e in &m.files {
                remove(&self.work(&e.checksum)?)?
            }
        }
        for name in ["part", "next", "draft"] {
            remove(&self.work(name)?)?
        }
        // Retain the ownership marker if a foreign entry prevents removing the directory.
        if fs::read_dir(&dir)
            .map_err(io)?
            .any(|e| e.map_or(true, |v| v.file_name() != "receiving"))
        {
            return Ok(());
        }
        remove(&self.work("receiving")?)?;
        let _ = fs::remove_dir(dir);
        let _ = fs::remove_dir(self.path("temp")?);
        Ok(())
    }
    fn verify_plan(
        &self,
        plan: &Plan,
        target: &Manifest,
        old: Option<&Manifest>,
        committed: bool,
    ) -> Result<()> {
        target.verify()?;
        if target.kit != plan.to || (!committed && old.map(|m| &m.kit) != plan.from.as_ref()) {
            return Err("journal".into());
        }
        let mut seen = std::collections::HashSet::new();
        for c in &plan.changes {
            self.path(&c.path)?;
            if committed {
                continue;
            }
            let prev = old.and_then(|m| m.get(&c.path));
            let next = target.get(&c.path);
            if !seen.insert(&c.path)
                || (c.backup && prev.is_none())
                || (!c.backup && next.is_none())
            {
                return Err("journal".into());
            }
            validate(next.or(prev).ok_or("journal")?)?;
            self.path(&c.path)?;
        }
        Ok(())
    }
    pub(super) fn recover(&mut self) -> Result<()> {
        let dir = self.path(TEMP)?;
        if !exists(&dir)? {
            return Ok(());
        }
        if !exists(&self.work("receiving")?)? {
            if fs::read_dir(&dir).map_err(io)?.next().is_none() {
                fs::remove_dir(dir).map_err(io)?;
                return Ok(());
            }
            // Legacy cleanup removed receiving even when unrelated files remained.
            for e in fs::read_dir(&dir).map_err(io)? {
                let name = e.map_err(io)?.file_name();
                let name = name.to_string_lossy();
                if matches!(
                    name.as_ref(),
                    "plan" | "next" | "part" | "draft" | "cache.json"
                ) || name.starts_with("old-")
                    || name.starts_with("file-")
                    || (name.len() == 64 && name.bytes().all(|c| c.is_ascii_hexdigit()))
                {
                    return Err("journal".into());
                }
            }
            write(&self.work("receiving")?, &"hsw-staging-v1")?;
        }
        if read_json::<String>(&self.work("receiving")?).as_deref() != Ok("hsw-staging-v1") {
            return Err("journal".into());
        }
        let journal = self.work("plan")?;
        if exists(&journal)? {
            self.event("recover", -1);
            let plan: Plan = read_json(&journal).map_err(|_| "journal")?;
            let installed = self.installed()?;
            // Moving next to manifest.json is the sole commit point, even
            // when repairing files without a change of kit version.
            if !exists(&self.work("next")?)? {
                self.verify_plan(&plan, installed.as_ref().ok_or("journal")?, None, true)?;
                return self.finish(&plan);
            }
            let target: Manifest = read_json(&self.work("next")?)?;
            self.verify_plan(&plan, &target, installed.as_ref(), false)?;
            self.rollback(&plan, &target)?;
            remove(&journal)?;
        }
        // 'next' without 'plan' means prepared but not yet applying.
        for name in ["next", "draft", "part"] {
            remove(&self.work(name)?)?
        }
        Ok(())
    }

    fn rollback(&mut self, plan: &Plan, target: &Manifest) -> Result<()> {
        for (i, c) in plan.changes.iter().enumerate().rev() {
            let live = self.path(&c.path)?;
            let backup = self.work(&format!("old-{i}"))?;
            if c.backup && !exists(&backup)? {
                continue;
            }
            if exists(&live)? {
                let entry = target.get(&c.path).ok_or("journal")?;
                let stage = self.work(&target.staging(entry))?;
                if exists(&stage)? || !self.inspect(entry, &live, None, false)? {
                    return Err("journal".into());
                }
                fs::rename(&live, stage).map_err(io)?;
            }
            if c.backup {
                fs::rename(backup, live).map_err(io)?
            }
        }
        Ok(())
    }

    fn finish(&self, plan: &Plan) -> Result<()> {
        for (i, c) in plan.changes.iter().enumerate() {
            if c.backup {
                remove(&self.work(&format!("old-{i}"))?)?
            }
        }
        remove(&self.work("plan")?)?;
        self.clean()
    }

    pub(super) fn apply(&mut self, plan: &Plan, target: &Manifest) -> Result<()> {
        let previous = self.installed()?;
        self.verify_plan(plan, target, previous.as_ref(), false)?;
        for i in 0..plan.changes.len() {
            if exists(&self.work(&format!("old-{i}"))?)? {
                return Err("journal".into());
            }
        }
        // Recheck the complete staged set before entering the critical section.
        for c in &plan.changes {
            self.stop()?;
            if let Some(e) = target.get(&c.path) {
                let staged = self.work(&target.staging(e))?;
                let meta = metadata(&staged)?.ok_or("checksum")?;
                if !meta.is_file()
                    || meta.len() != e.size
                    || !self
                        .verified
                        .get(&staged)
                        .is_some_and(|(entry, t)| entry == e && meta.modified().ok() == Some(*t))
                {
                    return Err("checksum".into());
                }
            } else {
                let old = previous
                    .as_ref()
                    .and_then(|m| m.get(&c.path))
                    .ok_or("journal")?;
                if !self.inspect(old, &self.path(&c.path)?, None, true)? {
                    return Err(format!("conflict|{}", c.path));
                }
            }
        }
        let next = self.work("next")?;
        write(&next, target)?;
        let draft = self.work("draft")?;
        write(&draft, plan)?;
        self.stop()?;
        fs::rename(draft, self.work("plan")?).map_err(io)?;
        self.event("install", 0);
        // Cancellation after this point waits for commit or rollback.
        let result = (|| -> Result<()> {
            for (i, c) in plan.changes.iter().enumerate() {
                let live = self.path(&c.path)?;
                if c.backup {
                    fs::rename(&live, self.work(&format!("old-{i}"))?).map_err(io)?;
                }
                if let Some(e) = target.get(&c.path) {
                    fs::create_dir_all(live.parent().ok_or("unsafe")?).map_err(io)?;
                    if exists(&live)? {
                        return Err(format!("conflict|{}", c.path));
                    }
                    let staged = self.work(&target.staging(e))?;
                    if c.path.starts_with("minecraft/mods/") {
                        rename_unique(&staged, &live)?;
                    } else {
                        fs::rename(staged, &live).map_err(io)?
                    }
                }
                self.event(
                    "install",
                    percent(i as u64 + 1, plan.changes.len() as u64 + 1),
                );
                #[cfg(test)]
                if i == 2 && (self.fault == "crash" || self.fault == "replace") {
                    return Err(self.fault.into());
                }
            }
            fs::rename(next, self.path(RECORD)?).map_err(io)
        })();
        #[cfg(test)]
        if self.fault == "crash" || self.fault == "committed" {
            return Err("crash".into());
        }
        if let Err(e) = result {
            self.recover()?;
            return Err(e);
        }
        self.finish(plan)?;
        self.event("install", 100);
        Ok(())
    }
}
pub(super) fn rename_unique(src: &Path, dst: &Path) -> Result<()> {
    if exists(dst)? {
        return Err("pathBusy".into());
    }
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::ffi::OsStrExt;
        extern "C" {
            fn renamex_np(from: *const c_char, to: *const c_char, flags: u32) -> i32;
        }
        let from = CString::new(src.as_os_str().as_bytes()).map_err(|_| "unsafe")?;
        let to = CString::new(dst.as_os_str().as_bytes()).map_err(|_| "unsafe")?;
        // Darwin RENAME_EXCL prevents clobbering a newly appeared Finder file.
        if unsafe { renamex_np(from.as_ptr(), to.as_ptr(), 4) } != 0 {
            return Err(io(std::io::Error::last_os_error()));
        }
        Ok(())
    }
    #[cfg(not(target_os = "macos"))]
    {
        fs::hard_link(src, dst).map_err(io)?;
        fs::remove_file(src).map_err(io)
    }
}
