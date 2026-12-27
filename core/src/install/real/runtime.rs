use super::*;
use flate2::read::GzDecoder;
use std::collections::BTreeSet;

pub(in crate::install) struct Tree {
    pub(in crate::install) dir: PathBuf,
    created: Vec<PathBuf>,
}
impl Drop for Tree {
    fn drop(&mut self) {
        for p in self.created.iter().rev() {
            if p.is_dir() {
                let _ = fs::remove_dir(p);
            } else {
                let _ = fs::remove_file(p);
            }
        }
        let _ = fs::remove_dir(&self.dir);
    }
}
fn relative(s: &str) -> Result<&str> {
    let (_, path) = s.split_once('/').ok_or("archive")?;
    if !path.starts_with("Contents/")
        || s.len() > 1024
        || s.split('/')
            .any(|x| x.is_empty() || x == "." || x == ".." || x.contains(['\\', ':']))
    {
        return Err("archive".into());
    }
    Ok(path)
}
fn link(path: &str, dest: &str) -> Result<String> {
    let name = dest.strip_prefix("../java.base/").ok_or("archive")?;
    if !path.starts_with("Contents/Home/legal/")
        || name.contains('/')
        || name != path.rsplit('/').next().unwrap()
        || name == ".."
        || name == "."
    {
        return Err("archive".into());
    }
    Ok(format!("Contents/Home/legal/java.base/{name}"))
}
fn unpack(
    c: &mut Context,
    archive: &Path,
    version: &str,
    root: &Path,
) -> Result<(Tree, Vec<Entry>)> {
    c.step("unpack");
    let mut t = Tree {
        dir: root.join(format!(
            "runtime-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        )),
        created: vec![],
    };
    fs::create_dir(&t.dir).map_err(io)?;
    let mut tar = tar::Archive::new(GzDecoder::new(File::open(archive).map_err(io)?));
    let mut entries = BTreeMap::new();
    let mut seen = BTreeSet::new();
    let mut links = vec![];
    let mut total = 0u64;
    for entry in tar.entries().map_err(|_| "archive")? {
        let mut f = entry.map_err(|_| "archive")?;
        let ty = f.header().entry_type();
        let name = f
            .path()
            .map_err(|_| "archive")?
            .to_str()
            .ok_or("archive")?
            .to_owned();
        if ty.is_dir() {
            if name.starts_with('/') || name.split('/').any(|x| x == "..") {
                return Err("archive".into());
            }
            continue;
        }
        let path = relative(&name)?.to_owned();
        if !seen.insert(path.to_lowercase()) || seen.len() > 10000 {
            return Err("archive".into());
        }
        let file = t.dir.join(&path);
        let mut d = t.dir.clone();
        for part in Path::new(&path).parent().unwrap().iter() {
            d.push(part);
            if !exists(&d)? {
                fs::create_dir(&d).map_err(io)?;
                t.created.push(d.clone())
            }
        }
        if ty.is_symlink() {
            let target = f.link_name().map_err(|_| "archive")?.ok_or("archive")?;
            links.push((
                path.clone(),
                link(&path, target.to_str().ok_or("archive")?)?,
            ));
            continue;
        }
        if !ty.is_file() || f.size() > 512 * 1024 * 1024 {
            return Err("archive".into());
        }
        total += f.size();
        if total > 1024 * 1024 * 1024 {
            return Err("archive".into());
        }
        let mut out = fresh(&file)?;
        t.created.push(file.clone());
        let mut hash = Sha256::new();
        let mut buf = [0; CHUNK];
        let mut size = 0;
        loop {
            if c.cancel.load(Ordering::Acquire) {
                return Err("cancel".into());
            }
            let n = f.read(&mut buf).map_err(|_| "archive")?;
            if n == 0 {
                break;
            }
            out.write_all(&buf[..n]).map_err(io)?;
            hash.update(&buf[..n]);
            size += n as u64;
        }
        if size != f.size() {
            return Err("archive".into());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = if f.header().mode().map_err(|_| "archive")? & 0o111 != 0 {
                0o755
            } else {
                0o644
            };
            out.set_permissions(fs::Permissions::from_mode(mode))
                .map_err(io)?;
        }
        entries.insert(
            path.clone(),
            Entry {
                path: format!("java/Zulu.jre/{path}"),
                size,
                algorithm: "sha256".into(),
                checksum: format!("{:x}", hash.finalize()),
            },
        );
    }
    for (path, target) in links {
        let mut e = entries.get(&target).ok_or("archive")?.clone();
        if e.size > 1024 * 1024 {
            return Err("archive".into());
        }
        let file = t.dir.join(&path);
        fs::hard_link(t.dir.join(target), &file).map_err(io)?;
        t.created.push(file);
        e.path = format!("java/Zulu.jre/{path}");
        entries.insert(path, e);
    }
    for req in [
        "Contents/Home/lib/modules",
        "Contents/Home/lib/server/libjvm.dylib",
        "Contents/Home/release",
        "Contents/Home/bin/java",
        "Contents/Home/lib/libjli.dylib",
    ] {
        if !entries.contains_key(req) {
            return Err("archive".into());
        }
    }
    let (_, v) = crate::java::inspect(&t.dir.to_string_lossy()).map_err(|_| "runtime")?;
    if v != version {
        return Err("runtime".into());
    }
    Ok((t, entries.into_values().collect()))
}
pub(super) fn prepare(
    root: &Path,
    c: &mut Context,
    b: &mut Bundle,
    pkg: Option<Value>,
    old: Option<&Manifest>,
    prechecked: &mut BTreeMap<PathBuf, (Entry, std::time::SystemTime)>,
) -> Result<(Option<Tree>, u64)> {
    let mut previous = vec![];
    if let Some(m) = old {
        if m.components.contains_key("java_archive") {
            previous.extend(
                m.files
                    .iter()
                    .filter(|e| e.path.starts_with("java/Zulu.jre/"))
                    .cloned(),
            );
            if pkg.is_none() {
                for k in ["java", "java_archive"] {
                    b.versions
                        .insert(k.into(), m.components.get(k).ok_or("manifest")?.clone());
                }
            }
        }
    }
    let mut bytes = 0;
    let mut tree = None;
    let mut files = previous;
    if let Some(pkg) = pkg {
        let url = text(&pkg, "download_url")?;
        #[cfg(test)]
        println!("Azul size {}", pkg["size"]);
        let expected = &b.versions["java_archive"];
        let src = Remote::new(FilePlan {
            target_versions: b.versions.clone(),
            files: vec![Download {
                component: "java".into(),
                path: "java/runtime.tar.gz".into(),
                size: None,
                url: url.into(),
                sha256: Some(expected.clone()),
                sha1: None,
            }],
        })?;
        let mut job = Job::new(root, &src, c.cancel, c.emit);
        let mut good = !files.is_empty()
            && old.and_then(|m| m.components.get("java_archive")) == Some(expected);
        if good {
            job.event("check", -1);
            for e in &files {
                if !job.inspect(e, &job.path(&e.path)?, None, true)? {
                    good = false;
                    break;
                }
            }
            good &= crate::java::managed(root)["version"] == b.versions["java"];
        }
        if good {
            *prechecked = job.verified;
        } else {
            job.start_work()?;
            let item = &src.target().files[0];
            let temp = job.work(&src.target().staging(item))?;
            job.register_cache(src.target(), &[item])?;
            if !job.inspect(item, &temp, None, true)? {
                if fs2::available_space(root).map_err(io)? < 512 * 1024 * 1024 {
                    return Err("diskFull".into());
                }
                job.stage(&[item])?;
                bytes = job.stats.copied;
            }
            // Azul reports a rounded decimal kilobyte size for some packages.
            // Always require exact SHA-256. Reject deviations outside that rounding interval.
            let actual = fs::metadata(&temp).map_err(io)?.len();
            if let Some(n) = pkg["size"].as_u64() {
                if n != actual && (n % 1000 != 0 || n.abs_diff(actual) >= 1000) {
                    return Err("size".into());
                }
            }
            let dir = job.path(TEMP)?;
            let (t, items) = unpack(c, &temp, &b.versions["java"], &dir)?;

            tree = Some(t);
            files = items;
        }
    }
    if b.versions.contains_key("java") && files.is_empty() {
        return Err("runtime".into());
    }
    for e in files {
        b.add(
            "java",
            e.path,
            "https://cdn.azul.com/".into(),
            Some(e.size),
            None,
            Some(e.checksum),
        )?;
    }
    Ok((tree, bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reject_links_and_traversal() {
        for bad in [
            "../Contents/a",
            "Zulu/Contents/../../../escape",
            "/Contents/file",
            "Zulu/Contents/a\\b",
            "Zulu/elsewhere",
        ] {
            assert!(relative(bad).is_err())
        }
        let path = "Contents/Home/legal/java.management/LICENSE";
        assert!(link(path, "../java.base/LICENSE").is_ok());
        for bad in [
            "../../x",
            "/tmp/file",
            "../java.base/../../x",
            "../java.base/not-license",
        ] {
            assert!(link(path, bad).is_err())
        }
    }
    #[test]
    fn reject_bad_archive() {
        let t = crate::install::tests::Temp::new();
        let cancel = AtomicBool::new(false);
        let mut c = Context {
            cancel: &cancel,
            client: Client::default(),
            emit: &mut |_, _| {},
            phase: "",
            requests: 0,
            bytes: 0,
        };
        let f = t.0.join("invalid.gz");
        fs::write(&f, b"truncated").unwrap();
        assert!(unpack(&mut c, &f, "25", &t.0).is_err());
        assert_eq!(fs::read_dir(&t.0).unwrap().count(), 1);
    }
}
