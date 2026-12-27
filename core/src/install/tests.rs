use super::*;
use std::{sync::atomic::AtomicUsize, time::Instant};
pub(super) struct Temp(pub(super) PathBuf);
impl Temp {
    pub(super) fn new() -> Self {
        static N: AtomicUsize = AtomicUsize::new(0);
        let p = std::env::temp_dir().join(format!(
            "HsW 1.5-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&p).unwrap();
        Self(p)
    }
    pub(super) fn run(&self, b: bool, mode: &'static str) -> Result<Stats> {
        let mut src = Local::new(b);
        if mode == "checksum" {
            src.corrupt();
        }
        let cancel = AtomicBool::new(false);
        let mut events = vec![];
        let mut cb = |step: &str, pct: i32| {
            assert!((-1..=100).contains(&pct));
            if mode == step && pct >= 23 {
                cancel.store(true, Ordering::Release)
            }
            events.push((step.to_owned(), pct));
        };
        let mut j = Job::new(&self.0, &src, &cancel, &mut cb);
        j.fault = mode;
        let start = Instant::now();
        j.run(mode == "startup")?;
        println!(
            "kit={} mode={} {:?} {:?}",
            src.target().kit,
            mode,
            start.elapsed(),
            j.stats
        );
        let stats = j.stats;
        if mode == "noop" {
            assert!(!events.iter().any(|e| e.0 == "copy"));
        }
        Ok(stats)
    }
    fn good(&self, b: bool) {
        let src = Local::new(b);
        assert_eq!(
            read_json::<Manifest>(&self.0.join(RECORD)).unwrap(),
            *src.target()
        );
        for e in &src.target().files {
            let mut f = File::open(self.0.join(&e.path)).unwrap();
            let mut h = Sha256::new();
            std::io::copy(&mut f, &mut h).unwrap();
            assert_eq!(format!("{:x}", h.finalize()), e.checksum);
        }
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
const MB: u64 = 1048576;
#[test]
fn lifecycle() {
    let mut t = Temp::new();
    let a = Local::new(false);
    let files = &a.target().files;
    let path = t.0.join(&files[5].path);
    let record = t.0.join(RECORD);
    assert_eq!(t.run(false, "first").unwrap().copied, 20 * MB);
    let stamp = |p: &Path| fs::metadata(p).unwrap().modified().unwrap();
    let original = stamp(&path);
    let manifest = stamp(&record);
    assert_eq!(t.run(false, "noop").unwrap().kept, 10);
    assert_eq!(stamp(&record), manifest);
    let change = t.run(true, "upgrade").unwrap();
    assert_eq!(
        (change.kept, change.copied, change.removed),
        (3, 14 * MB, 2)
    );
    assert_eq!(stamp(&path), original);
    assert!(!t.0.join(&files[8].path).exists());
    assert!(!t.0.join("temp").exists());
    assert_eq!(t.run(true, "noop").unwrap().copied, 0);
    File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .write_all(b"bad")
        .unwrap();
    let repaired = t.run(true, "damage").unwrap();
    assert_eq!((repaired.repaired, repaired.copied), (1, 2 * MB));
    fs::remove_file(path).unwrap();
    assert_eq!(t.run(true, "missing").unwrap().repaired, 1);
    let moved = t.0.with_extension("перенос");
    fs::rename(&t.0, &moved).unwrap();
    t.0 = moved;
    assert_eq!(t.run(true, "noop").unwrap().kept, 10);
    t.good(true);
}
#[test]
fn cancellation_resume() {
    let t = Temp::new();
    t.run(false, "").unwrap();
    for mode in ["check", "copy"] {
        assert_eq!(t.run(true, mode).unwrap_err(), "cancel");
        t.good(false);
    }
    t.run(true, "startup").unwrap();
    let stats = t.run(true, "resume").unwrap();
    assert_eq!((stats.reused, stats.copied), (1, 12 * MB));
    t.good(true);
}
#[test]
fn failed_preparation() {
    let t = Temp::new();
    t.run(false, "").unwrap();
    assert!(t.run(true, "space").unwrap_err().starts_with("space|"));
    assert!(!t.0.join("temp").exists());
    assert_eq!(t.run(true, "checksum").unwrap_err(), "checksum");
    t.good(false);
    assert!(t.run(true, "replace").is_err());
    t.good(false);
    assert_eq!(t.run(true, "resume").unwrap().reused, 7);
}
#[test]
fn interrupted_commit() {
    for (mode, committed) in [("crash", false), ("committed", true)] {
        let t = Temp::new();
        t.run(false, "").unwrap();
        assert_eq!(t.run(true, mode).unwrap_err(), "crash");
        assert!(t.0.join(TEMP).join("plan").exists());
        for _ in 0..2 {
            t.run(false, "startup").unwrap();
            t.good(committed);
        }
        t.run(true, "").unwrap();
        assert!(!t.0.join("temp").exists());
    }
}
#[test]
fn user_data_and_external_java() {
    let t = Temp::new();
    let external = Temp::new();
    let ext = external.0.join("bin-java");
    fs::write(&ext, "external").unwrap();
    let settings = json_settings(&ext);
    fs::write(t.0.join("settings.json"), &settings).unwrap();
    let paths = [
        "account.dat",
        "minecraft/config/mod",
        "minecraft/saves/world",
        "minecraft/screenshots/s",
        "minecraft/resourcepacks/r",
        "minecraft/options.txt",
        "minecraft/logs/l",
        "minecraft/mods/custom.jar",
        "temp/user",
    ];
    for rel in paths {
        let p = t.0.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, "private").unwrap();
    }
    t.run(false, "").unwrap();
    t.run(true, "").unwrap();
    for rel in paths {
        assert_eq!(fs::read(t.0.join(rel)).unwrap(), b"private")
    }
    assert_eq!(
        fs::read_to_string(t.0.join("settings.json")).unwrap(),
        settings
    );
    assert_eq!(fs::read(ext).unwrap(), b"external");
}
fn json_settings(ext: &Path) -> String {
    serde_json::json!({"java_path":ext,"java_mode":"manual"}).to_string()
}
#[test]
fn conflict_and_untrusted_manifest() {
    let t = Temp::new();
    let p = t.0.join("java/hsw-test.bin");
    fs::create_dir(p.parent().unwrap()).unwrap();
    fs::write(&p, b"mine").unwrap();
    assert!(t.run(false, "").unwrap_err().starts_with("conflict"));
    fs::write(t.0.join(RECORD), b"{").unwrap();
    assert_eq!(t.run(false, "").unwrap_err(), "manifest");
    assert_eq!(fs::read(&p).unwrap(), b"mine");
    let mut m = Local::new(false).target().clone();
    for bad in [
        "../other",
        "java/../../other",
        "minecraft/saves/game",
        "/etc/file",
        "java/..\\x",
        "java/C:x",
    ] {
        m.files[0].path = bad.into();
        assert!(validate(&m.files[0]).is_err());
        fs::write(t.0.join(RECORD), serde_json::to_vec(&m).unwrap()).unwrap();
        assert_eq!(t.run(true, "").unwrap_err(), "manifest");
    }
}
#[cfg(unix)]
#[test]
fn symlinks_and_permissions() {
    use std::os::unix::fs::{symlink, PermissionsExt};
    let t = Temp::new();
    let ext = Temp::new();
    for rel in ["java", "temp", "manifest.json"] {
        let p = t.0.join(rel);
        symlink(&ext.0, &p).unwrap();
        assert_eq!(t.run(false, "").unwrap_err(), "unsafe");
        fs::remove_file(p).unwrap();
    }
    assert_eq!(fs::read_dir(&ext.0).unwrap().count(), 0);
    fs::set_permissions(&t.0, fs::Permissions::from_mode(0o555)).unwrap();
    let result = t.run(false, "");
    fs::set_permissions(&t.0, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(result.unwrap_err(), "io");
}
#[test]
fn one_operation() {
    assert!(hsw_begin());
    assert!(!hsw_begin());
    hsw_cancel();
    assert!(CANCEL.load(Ordering::Acquire));
    RUNNING.store(false, Ordering::Release);
}
#[test]
fn obsolete_modified_is_conflict() {
    let t = Temp::new();
    t.run(false, "").unwrap();
    let p = t.0.join("minecraft/libraries/hsw-old.bin");
    fs::write(&p, "mine").unwrap();
    assert!(t.run(true, "").unwrap_err().starts_with("conflict"));
    assert_eq!(fs::read(p).unwrap(), b"mine");
}

#[test]
fn cached_corruption_and_partial_file() {
    let t = Temp::new();
    assert_eq!(t.run(false, "copy").unwrap_err(), "cancel");
    let dir = t.0.join(TEMP);
    let hash = Local::new(false).target().files[0].checksum.clone();
    File::options()
        .write(true)
        .open(dir.join(hash))
        .unwrap()
        .write_all(b"bad")
        .unwrap();
    assert!(dir.join("part").exists());
    let stats = t.run(false, "retry").unwrap();
    assert_eq!((stats.reused, stats.copied), (1, 18 * MB));
    t.good(false);
}

#[test]
fn unknown_staging_data_is_preserved() {
    let t = Temp::new();
    let dir = t.0.join(TEMP);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("part"), b"private").unwrap();
    fs::write(dir.join("receiving"), b"user").unwrap();
    assert_eq!(t.run(false, "").unwrap_err(), "journal");
    assert_eq!(fs::read(dir.join("part")).unwrap(), b"private");
}

#[test]
fn restart_separate_process() {
    // Only the child process exits. The parent owns the temporary installation.
    if let Ok(path) = std::env::var("HSW_TEST_CHILD") {
        let source = Local::new(true);
        let cancel = AtomicBool::new(false);
        let mut cb = |step: &str, n: i32| {
            if step == "install" && n > 0 {
                std::process::exit(73)
            }
        };
        let mut job = Job::new(Path::new(&path), &source, &cancel, &mut cb);
        job.run(false).unwrap();
        panic!("commit was not interrupted")
    }
    let t = Temp::new();
    t.run(false, "").unwrap();
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "install::tests::restart_separate_process"])
        .env("HSW_TEST_CHILD", &t.0)
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(73));
    t.run(false, "startup").unwrap();
    t.good(false);
    assert_eq!(t.run(true, "after-crash").unwrap().reused, 7);
    t.good(true);
}

#[test]
fn foreign_after_start() {
    let t = Temp::new();
    let other = t.0.join(TEMP).join("keep.txt");
    let src = Local::new(false);
    let cancel = AtomicBool::new(false);
    Job::new(&t.0, &src, &cancel, &mut |s, n| {
        if s == "copy" && n == 0 {
            fs::write(&other, b"user").unwrap()
        }
    })
    .run(false)
    .unwrap();
    t.run(false, "noop").unwrap();
    t.run(true, "").unwrap();
    t.good(true);
    assert_eq!(fs::read(other).unwrap(), b"user");
}
