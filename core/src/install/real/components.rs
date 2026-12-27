//! User-provided components are inspected and staged from the same verified bytes.
use super::*;
use crate::resolve::{
    self,
    jar::{self, Mod},
};
use std::io::Cursor;
fn check(cancel: &AtomicBool) -> Result<()> {
    if cancel.load(Ordering::Acquire) {
        Err("cancel".into())
    } else {
        Ok(())
    }
}
// Verify CRCs with a bounded read. Never extract classes or execute the archive.
fn verify_archive(data: &[u8], cancel: &AtomicBool) -> Result<()> {
    let mut z = zip::ZipArchive::new(Cursor::new(data)).map_err(|_| "modJar")?;
    if z.len() > 100000 {
        return Err("modJar".into());
    }
    let mut remaining = 512u64 * 1024 * 1024;
    let mut buf = [0; CHUNK];
    for i in 0..z.len() {
        check(cancel)?;
        let mut entry = z.by_index(i).map_err(|_| "modJar")?;
        if entry.enclosed_name().is_none() || entry.size() > remaining || entry.is_symlink() {
            return Err("modJar".into());
        }
        let mut left = entry.size();
        remaining -= left;
        loop {
            check(cancel)?;
            let n = entry.read(&mut buf).map_err(|_| "modJar")?;
            if n == 0 {
                break;
            }
            left = left.checked_sub(n as u64).ok_or("modJar")?;
        }
        if left != 0 {
            return Err("modJar".into());
        }
    }
    Ok(())
}

struct Package {
    id: &'static str,
    data: Vec<u8>,
    mods: Vec<Mod>,
}
impl Package {
    fn read(root: &Path, id: &'static str, cancel: &AtomicBool) -> Result<Self> {
        check(cancel)?;
        let dir = root.join("Components");
        if !metadata(&dir)?.is_some_and(|m| m.is_dir()) {
            return Err("components".into());
        }
        let load = |suffix: &str, max: u64| -> Result<Vec<u8>> {
            let p = dir.join(format!("{id}.jar{suffix}"));
            let meta = metadata(&p)?.filter(|m| m.is_file()).ok_or("components")?;
            if !(1..=max).contains(&meta.len()) {
                return Err("size".into());
            }
            let mut b = Vec::new();
            File::open(p)
                .map_err(io)?
                .take(max + 1)
                .read_to_end(&mut b)
                .map_err(io)?;
            if b.len() as u64 != meta.len() {
                return Err("size".into());
            }
            Ok(b)
        };
        let data = load("", 128 * 1024 * 1024)?;
        let sum = load(".sha256", 1024)?;
        let hash = std::str::from_utf8(&sum)
            .map_err(|_| "checksum")?
            .split_whitespace()
            .next()
            .ok_or("checksum")?;
        if !hash.eq_ignore_ascii_case(&format!("{:x}", Sha256::digest(&data))) {
            return Err("checksum".into());
        }
        verify_archive(&data, cancel)?;
        let mut mods = jar::from_bytes(&data).map_err(|_| "modJar")?;
        if mods[0].id != id || mods[0].environment == "server" {
            return Err("modId".into());
        }
        mods.retain(|m| m.environment != "server");
        Ok(Self { id, data, mods })
    }
}

fn requirements(packages: &[Package]) -> Result<Value> {
    let mut ids = BTreeMap::new();
    let constraints = packages.iter().flat_map(|p| &p.mods).collect::<Vec<_>>();
    for m in &constraints {
        for id in std::iter::once(&m.id).chain(&m.provides) {
            if let Some(prev) = ids.insert(id, m.version.as_str()) {
                if prev != m.version || packages.iter().any(|p| p.id == id) {
                    return Err("modId".into());
                }
            }
        }
    }
    for m in &constraints {
        for (rules, want) in [(&m.depends, true), (&m.breaks, false)] {
            for (id, pred) in rules {
                if matches!(id.as_str(), "minecraft" | "fabricloader" | "java") {
                    continue;
                }
                match ids.get(id) {
                    Some(v)
                        if resolve::version::matches(v, pred).map_err(|_| "dependency")?
                            != want =>
                    {
                        return Err("modConflict".into())
                    }
                    None if want => return Err("modMissing".into()),
                    _ => (),
                }
            }
        }
    }
    Ok(json!({"constraints":constraints,"depends":{}}))
}

pub(super) fn plan(
    root: &Path,
    c: &mut Context,
    old: Option<&Manifest>,
    manual: Option<&str>,
    metrics: &mut Value,
) -> Result<(Bundle, Option<Value>)> {
    c.step("hswCheck");
    let start = Instant::now();
    let hsw = Package::read(root, "b173", c.cancel)?;
    c.step("modCheck");
    let packages = [hsw, Package::read(root, "fabric-api", c.cancel)?];
    let mut release = requirements(&packages)?;
    metrics["components_ms"] = json!(start.elapsed().as_millis());
    let installed = Installed {
        root,
        manifest: old,
    };
    let source = Local::new(false);
    let job = Job::new(root, &source, c.cancel, c.emit);
    let dir = job.path("minecraft/mods")?;
    if exists(&dir)? {
        for entry in fs::read_dir(dir).map_err(io)? {
            let p = entry.map_err(io)?.path();
            if !p.extension().is_some_and(|x| x.eq_ignore_ascii_case("jar")) {
                continue;
            }
            let path = format!(
                "minecraft/mods/{}",
                p.file_name().unwrap().to_string_lossy()
            );
            if !old.is_some_and(|m| m.get(&path).is_some()) {
                return Err(format!("conflict|{path}"));
            }
        }
    }
    drop(job);
    c.step("dependencies");
    let mut result = None;
    if let Some(game) = installed.version("minecraft") {
        if resolve::allowed(&release, "minecraft", game).map_err(|_| "dependency")? {
            release["depends"]["minecraft"] = json!(game);
            match environment(
                &installed,
                true,
                c,
                manual,
                &release,
                &Value::Null,
                &Value::Null,
            ) {
                Ok(v) => result = Some(v),
                Err(e) if e == "dependency" => (),
                Err(e) => return Err(e),
            }
        }
    }
    if result.is_none() {
        let manifest = c.json("https://piston-meta.mojang.com/mc/game/version_manifest_v2.json")?;
        let games = c.json("https://meta.fabricmc.net/v2/versions/game")?;
        let choices = resolve::catalog::games(&json!({"minecraft":manifest,"fabric_games":games}))
            .map_err(|_| "metadata")?;
        for game in choices {
            check(c.cancel)?;
            if !resolve::allowed(&release, "minecraft", &game).map_err(|_| "dependency")? {
                continue;
            }
            release["depends"]["minecraft"] = json!(game);
            match environment(&installed, false, c, manual, &release, &manifest, &games) {
                Ok(v) => {
                    result = Some(v);
                    break;
                }
                Err(e) if e == "dependency" => continue,
                Err(e) => return Err(e),
            }
        }
    }
    let (mut bundle, pkg) = result.ok_or("modConflict")?;
    bundle.requirements = release;
    attach(&mut bundle, packages)?;
    Ok((bundle, pkg))
}

fn attach(bundle: &mut Bundle, packages: [Package; 2]) -> Result<()> {
    bundle.versions.insert("mods_source".into(), "local".into());
    for p in packages {
        let path = format!("minecraft/mods/{}.jar", p.id);
        let key = format!("mod.{}", p.id);
        bundle
            .versions
            .insert(key.clone(), p.mods[0].version.clone());
        bundle.versions.insert(format!("{key}.path"), path.clone());
        bundle.data(&key, path, p.data)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::install::tests::Temp;
    fn write(dir: &Path, id: &str, bytes: &[u8]) {
        fs::write(dir.join(format!("{id}.jar")), bytes).unwrap();
        fs::write(
            dir.join(format!("{id}.jar.sha256")),
            format!("{:x}", Sha256::digest(bytes)),
        )
        .unwrap();
    }
    fn fixture(id: &str, depends: Value) -> Vec<u8> {
        let mut z = zip::ZipWriter::new(Cursor::new(vec![]));
        z.start_file("fabric.mod.json", zip::write::SimpleFileOptions::default())
            .unwrap();
        z.write_all(
            json!({"id":id,"version":"1.0.0","schemaVersion":1,"depends":depends})
                .to_string()
                .as_bytes(),
        )
        .unwrap();
        z.finish().unwrap().into_inner()
    }
    fn exercise_transaction(parts: [Package; 2]) {
        let t = Temp::new();
        let mut bundle = Bundle::default();
        attach(&mut bundle, parts).unwrap();
        let mut remote = Remote::new(FilePlan {
            target_versions: bundle.versions,
            files: bundle.files.into_values().collect(),
        })
        .unwrap();
        remote.real = true;
        remote.inline = bundle.inline;
        let cancel = AtomicBool::new(false);
        for stage in 0..3 {
            if stage == 2 {
                fs::remove_file(t.0.join("minecraft/mods/b173.jar")).unwrap();
            }
            let mut cb = |_: &str, _: i32| {};
            let mut job = Job::new(&t.0, &remote, &cancel, &mut cb);
            job.run(false).unwrap();
            job.installed().unwrap().unwrap().verify().unwrap();
            assert_eq!(job.stats.kept, [0, 2, 1][stage]);
            for (name, data) in &remote.inline {
                assert_eq!(&fs::read(t.0.join(name)).unwrap(), data);
            }
        }
    }
    #[test]
    fn missing_and_invalid_inputs() {
        let t = Temp::new();
        let cancel = AtomicBool::new(false);
        let read = || Package::read(&t.0, "b173", &cancel).err().unwrap();
        assert_eq!(read(), "components");
        let dir = t.0.join("Components");
        fs::create_dir(&dir).unwrap();
        write(&dir, "b173", b"broken");
        assert_eq!(read(), "modJar");
        fs::write(dir.join("b173.jar"), b"changed").unwrap();
        assert_eq!(read(), "checksum");
        write(&dir, "b173", &fixture("other", json!({})));
        assert_eq!(read(), "modId");
    }
    #[test]
    fn both_components_must_match() {
        let t = Temp::new();
        let dir = t.0.join("Components");
        fs::create_dir(&dir).unwrap();
        let cancel = AtomicBool::new(false);
        write(
            &dir,
            "b173",
            &fixture("b173", json!({"fabric-api":">=1","minecraft":"1.2.3"})),
        );
        write(
            &dir,
            "fabric-api",
            &fixture("fabric-api", json!({"minecraft":">=1.0"})),
        );
        let hsw = Package::read(&t.0, "b173", &cancel).unwrap();
        assert_eq!(
            requirements(std::slice::from_ref(&hsw)).unwrap_err(),
            "modMissing"
        );
        let api = Package::read(&t.0, "fabric-api", &cancel).unwrap();
        let parts = [hsw, api];
        let rules = requirements(&parts).unwrap();
        exercise_transaction(parts);
        assert!(resolve::allowed(&rules, "minecraft", "1.2.3").unwrap());
        assert!(!resolve::allowed(&rules, "minecraft", "1.2.4").unwrap());
    }
    #[test]
    #[ignore = "requires user-supplied components, stages only in a temporary directory"]
    fn supplied_components() {
        let root = PathBuf::from(std::env::var_os("HSW_COMPONENT_TEST_ROOT").unwrap());
        let cancel = AtomicBool::new(false);
        let parts = ["b173", "fabric-api"].map(|id| Package::read(&root, id, &cancel).unwrap());
        let rules = requirements(&parts).unwrap();
        for p in &parts {
            println!("{} {}", p.id, p.mods[0].version);
        }
        for (id, v) in [
            ("minecraft", "HSW_TEST_GAME"),
            ("fabricloader", "HSW_TEST_LOADER"),
            ("java", "HSW_TEST_JAVA"),
        ] {
            assert!(resolve::allowed(&rules, id, &std::env::var(v).unwrap()).unwrap());
        }
        exercise_transaction(parts);
    }
}
