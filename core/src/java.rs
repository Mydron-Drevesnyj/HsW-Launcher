// Inspect the macOS launcher without executing user-supplied code.
#[cfg(unix)]
use std::os::unix::ffi::OsStrExt;

#[cfg(unix)]
fn executable(path: &Path) -> bool {
    unsafe extern "C" {
        fn access(path: *const std::ffi::c_char, mode: i32) -> i32;
    }
    let Ok(name) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    // X_OK checks the calling user's access, including ACLs.
    unsafe { access(name.as_ptr(), 1) == 0 }
}
use std::{
    fs,
    io::{Read, Seek, SeekFrom},
    path::Path,
};

fn arm64(mut file: fs::File) -> bool {
    let mut h = [0; 16];
    if file.read_exact(&mut h).is_err() {
        return false;
    }
    let executable = |h: &[u8]| {
        h.starts_with(&[0xcf, 0xfa, 0xed, 0xfe, 12, 0, 0, 1]) && h[12..16] == [2, 0, 0, 0]
    };
    if executable(&h) {
        return true;
    }
    let stride = match h[..4] {
        [0xca, 0xfe, 0xba, 0xbe] => 20,
        [0xca, 0xfe, 0xba, 0xbf] => 32,
        _ => return false,
    };
    let count = u32::from_be_bytes(h[4..8].try_into().unwrap());
    for i in 0..count.min(64) {
        if file.seek(SeekFrom::Start(8 + i as u64 * stride)).is_err()
            || file.read_exact(&mut h).is_err()
        {
            return false;
        }
        if h[..4] != [1, 0, 0, 12] {
            continue;
        }
        let offset = if stride == 20 {
            u32::from_be_bytes(h[8..12].try_into().unwrap()) as u64
        } else {
            u64::from_be_bytes(h[8..16].try_into().unwrap())
        };
        return file.seek(SeekFrom::Start(offset)).is_ok()
            && file.read_exact(&mut h).is_ok()
            && executable(&h);
    }
    false
}

pub fn inspect(path: &str) -> Result<(String, String), &'static str> {
    let mut p = Path::new(path).to_path_buf();
    if !p.is_absolute() {
        return Err("javaPath");
    }
    if p.is_dir() {
        if p.join("Contents/Home").is_dir() {
            p.push("Contents/Home")
        }
        p.push("bin/java");
    }
    if p.file_name().is_none_or(|n| n != "java") {
        return Err("javaPath");
    }
    let exe = p.canonicalize().map_err(|_| "javaPath")?;
    let meta = exe.metadata().map_err(|_| "javaPath")?;
    if !meta.is_file() || !exe.ends_with("bin/java") {
        return Err("javaPath");
    }
    #[cfg(unix)]
    if !executable(&exe) {
        return Err("javaExec");
    }
    if !arm64(fs::File::open(&exe).map_err(|_| "javaExec")?) {
        return Err("javaArch");
    }
    let home = exe.parent().and_then(Path::parent).ok_or("javaPath")?;
    let release = home.join("release");
    if !release.is_file() || !home.join("lib/libjli.dylib").is_file() {
        return Err("javaVersion");
    }
    let mut text = String::new();
    fs::File::open(release)
        .and_then(|f| f.take(65536).read_to_string(&mut text))
        .map_err(|_| "javaVersion")?;
    let version = text
        .lines()
        .find_map(|l| l.strip_prefix("JAVA_VERSION=\"")?.strip_suffix('"'))
        .filter(|v| {
            v.starts_with(|c: char| c.is_ascii_digit())
                && v.len() <= 64
                && v.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b".-_+".contains(&c))
        })
        .ok_or("javaVersion")?;
    Ok((p.to_string_lossy().into_owned(), version.into()))
}

// Static, read-only inspection. A system JVM and the synthetic 1.5 payload
// outside a verified Java home never establish a managed runtime.
pub fn managed(data: &Path) -> serde_json::Value {
    use serde_json::json;
    let missing = json!({"runtime":"absent"});
    let broken = json!({"runtime":"damaged"});
    let root = data.join("java");
    if data.is_symlink() || root.is_symlink() {
        return broken;
    }
    let entries = match fs::read_dir(&root) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return missing,
        Err(_) => return broken,
    };
    let mut roots = Vec::new();
    for e in entries {
        let Ok(e) = e else { return broken };
        let p = e.path();
        if p.is_symlink() {
            return broken;
        }
        if e.file_name() == "hsw-test.bin" || e.file_name() == ".DS_Store" {
            continue;
        }
        roots.push(p);
    }
    if roots.is_empty() {
        return missing;
    }
    let Ok(base) = root.canonicalize() else {
        return broken;
    };
    roots.sort();
    roots.insert(0, root);
    for dir in roots {
        for home in [dir.clone(), dir.join("Contents/Home")] {
            if ![
                "bin/java",
                "release",
                "lib/modules",
                "lib/libjli.dylib",
                "lib/server/libjvm.dylib",
            ]
            .iter()
            .all(|rel| {
                let p = home.join(rel);
                p.canonicalize().is_ok_and(|real| real.starts_with(&base))
                    && p.metadata().is_ok_and(|m| m.is_file() && m.len() > 0)
            }) {
                continue;
            }
            let Ok((_, version)) = inspect(&home.to_string_lossy()) else {
                continue;
            };
            let mut release = String::new();
            if fs::File::open(home.join("release"))
                .and_then(|f| f.take(65536).read_to_string(&mut release))
                .is_err()
            {
                continue;
            }
            let get = |prefix: &str| {
                release
                    .lines()
                    .find_map(|line| line.strip_prefix(prefix)?.strip_suffix('"'))
            };
            let Some(vendor) = get("IMPLEMENTOR=\"").filter(|s| !s.is_empty() && s.len() < 96)
            else {
                continue;
            };
            let provider = if vendor.contains("Azul")
                && get("IMPLEMENTOR_VERSION=\"").is_some_and(|s| s.to_lowercase().contains("zulu"))
            {
                "Azul Zulu"
            } else {
                vendor
            };
            return json!({"runtime":"installed","provider":provider,"version":version});
        }
    }
    broken
}

#[test]
fn managed_runtime_states() {
    let data = std::env::temp_dir().join(format!("hsw-managed-{}", std::process::id()));
    fs::create_dir(&data).unwrap();
    assert_eq!(managed(&data)["runtime"], "absent");
    let dir = data.join("java");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("hsw-test.bin"), b"fixture").unwrap();
    assert_eq!(managed(&data)["runtime"], "absent");
    fs::create_dir(dir.join("bin")).unwrap();
    assert_eq!(managed(&data)["runtime"], "damaged");
    fs::remove_dir_all(data).unwrap();
}
