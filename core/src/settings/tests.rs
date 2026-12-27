use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};
struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        let p = std::env::temp_dir().join(format!(
            "HsW проверка {}-{}",
            std::process::id(),
            COUNT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&p).unwrap();
        Self(p)
    }
    fn file(&self) -> PathBuf {
        self.0.join("settings.json")
    }
    fn call(&self, op: &str, settings: Value, mb: u64) -> Value {
        handle(
            serde_json::from_value(
                json!({"op":op,"root":self.0,"physical_mb":mb,"settings":settings}),
            )
            .unwrap(),
        )
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
#[test]
fn memory_12gb() {
    assert_eq!(ticks(12288), [512, 1024, 2048, 4096, 8192, 12288]);
    for n in ["512", "768", "1536", "3072", "6144", "12288"] {
        assert_eq!(memory(n, 12288), Ok(n.parse().unwrap()))
    }
    for n in [
        "", "-1", "0", "511", "12a", "512.5", "512,5", "12289", " 1024", "+1024",
    ] {
        assert!(memory(n, 12288).is_err())
    }
}
#[test]
fn memory_96gb_and_slider() {
    let tmp = Temp::new();
    let r = tmp.call("apply", json!({"memory_mb":65537}), 98304);
    assert_eq!(r["error"], "memory");
    assert_eq!(r["limit"], 65536);
    assert!(!tmp.file().exists());
    let points = ticks(65536);
    for n in 512..=65536 {
        assert_eq!(interpolate(&points, position(&points, n)), n);
    }
    assert_eq!(position(&points, 1536), 1.5);
}
#[test]
fn lower_physical_memory_requires_correction() {
    let t = Temp::new();
    let s = json!({"memory_mb":12288});
    assert!(t.call("apply", s, 16384)["error"].is_null());
    let loaded = t.call("load", Value::Null, 8192);
    assert_eq!(loaded["error"], "memory");
    assert_eq!(loaded["settings"]["memory_mb"], 12288);
    assert_eq!(
        t.call("defaults", Value::Null, 8192)["settings"]["memory_mb"],
        1024
    );
    assert_eq!(load(&t.file()).unwrap().memory_mb, 12288);
}
#[test]
fn only_apply_changes_disk() {
    let t = Temp::new();
    let d = t.call("load", Value::Null, 8192);
    assert_eq!(d["preview"], "-Xmx1024M");
    t.call("apply", d["settings"].clone(), 8192);
    assert!(!t.file().exists());
    let s = json!({"dark_theme":true,"language":"en","auto_launch":false,"memory_mb":1536,"jvm_arguments":"-Dfile.encoding=UTF-8"});
    let preview = t.call("preview", s.clone(), 8192);
    assert_eq!(preview["preview"], "-Xmx1536M -Dfile.encoding=UTF-8");
    assert!(!t.file().exists());
    t.call("apply", s.clone(), 8192);
    assert_eq!(
        t.call("load", Value::Null, 8192)["settings"],
        preview["settings"]
    );
    let original = fs::metadata(t.file()).unwrap().modified().unwrap();
    t.call("apply", s, 8192);
    assert_eq!(
        fs::metadata(t.file()).unwrap().modified().unwrap(),
        original
    );
    assert_eq!(fs::read_dir(&t.0).unwrap().count(), 1);
}
#[test]
fn partial_json_and_repair() {
    let t = Temp::new();
    fs::write(t.file(), r#"{"language":"en"}"#).unwrap();
    let r = t.call("load", Value::Null, 8192);
    assert_eq!(r["settings"]["language"], "en");
    assert_eq!(r["settings"]["memory_mb"], 1024);
    fs::write(t.file(), b"{").unwrap();
    let r = t.call("load", Value::Null, 8192);
    assert_eq!(r["error"], "corrupt");
    assert_eq!(fs::read(t.file()).unwrap(), b"{");
    t.call("apply", r["settings"].clone(), 8192);
    assert_eq!(load(&t.file()).unwrap(), Settings::default());
}
#[test]
fn invalid_args_never_written() {
    let t = Temp::new();
    for a in [
        "-Xmx1G",
        "-Xms512M \"-Xmx2G\"",
        "-XX:MaxHeapSize=1",
        "-Dpassword=test",
        "--accessToken sample",
        "-Dtest=\"broken",
        "abc",
    ] {
        let r = t.call("apply", json!({"jvm_arguments":a}), 8192);
        assert_eq!(r["preview"], "");
        assert!(!r["error"].is_null());
        assert!(!t.file().exists());
    }
    assert!(arguments(&format!("-Duser.language={}", "я".repeat(239))).is_ok());
    assert!(arguments(&format!("-Duser.language={}", "я".repeat(240))).is_err());
    assert!(arguments("-Dcustom=test").is_err());
}
#[test]
fn manual_java_required() {
    let t = Temp::new();
    for path in ["", "/bin/sh", "/no/such/bin/java"] {
        assert_eq!(
            t.call(
                "apply",
                json!({"java_mode":"manual","java_path":path}),
                8192
            )["error"],
            "javaPath"
        );
    }
    assert!(!t.file().exists());
}
#[test]
fn failed_replace_preserves_original() {
    let t = Temp::new();
    fs::write(t.file(), b"{}").unwrap();
    fs::write(
        t.0.join(format!(".settings-{}.tmp", std::process::id())),
        b"existing",
    )
    .unwrap();
    assert_eq!(
        t.call("apply", json!({"memory_mb":4096}), 8192)["error"],
        "write"
    );
    assert_eq!(fs::read(t.file()).unwrap(), b"{}");
}
#[cfg(unix)]
#[test]
fn no_write_permission() {
    use std::os::unix::fs::PermissionsExt;
    let t = Temp::new();
    fs::set_permissions(&t.0, fs::Permissions::from_mode(0o555)).unwrap();
    let r = t.call("apply", json!({"dark_theme":true}), 8192);
    fs::set_permissions(&t.0, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(r["error"], "write");
    assert!(!t.file().exists());
}

#[cfg(unix)]
#[test]
fn java_is_inspected_not_executed() {
    use std::os::unix::fs::PermissionsExt;
    let t = Temp::new();
    fs::create_dir(t.0.join("bin")).unwrap();
    let exe = t.0.join("bin/java");
    fs::write(&exe, b"#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(crate::java::inspect(exe.to_str().unwrap()), Err("javaExec"));
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(crate::java::inspect(exe.to_str().unwrap()), Err("javaArch"));
    fs::write(
        &exe,
        [0xcf, 0xfa, 0xed, 0xfe, 7, 0, 0, 1, 0, 0, 0, 0, 2, 0, 0, 0],
    )
    .unwrap();
    assert_eq!(crate::java::inspect(exe.to_str().unwrap()), Err("javaArch"));
    fs::write(
        &exe,
        [0xcf, 0xfa, 0xed, 0xfe, 12, 0, 0, 1, 0, 0, 0, 0, 2, 0, 0, 0],
    )
    .unwrap();
    assert_eq!(
        crate::java::inspect(exe.to_str().unwrap()),
        Err("javaVersion")
    );
}
#[test]
fn preview_updates_and_folder_is_explicit() {
    let t = Temp::new();
    for n in [1024, 1536, 4096] {
        assert_eq!(
            t.call("preview", json!({"memory_mb":n}), 8192)["preview"],
            format!("-Xmx{n}M")
        );
    }
    let folder = t.0.join("minecraft");
    assert!(!folder.exists());
    assert_eq!(
        t.call("folder", Value::Null, 8192)["folder"],
        folder.to_str().unwrap()
    );
    assert!(folder.is_dir());
    assert!(!t.file().exists());
}

#[test]
fn actual_jvm_arguments_and_quoted_values() {
    assert_eq!(parse_args("").unwrap().1.len(), 0);
    let (preview, args) =
        parse_args("-ea -Duser.language=\"Привет мир\" -Duser.country='two words' -Xms512M")
            .unwrap();
    assert!(preview.contains("Привет"));
    assert_eq!(
        args,
        [
            "-ea",
            "-Duser.language=Привет мир",
            "-Duser.country=two words",
            "-Xms512M"
        ]
    );
    for invalid in [
        "-Dtest='oops",
        "-Xmx3G",
        "-XX:MaxHeapSize=2048M",
        "-jar a.jar",
        "-cp",
        "@options",
        "-Djava.class.path=x",
        "-Dfabric.addMods=x",
        "other.Main",
        "--module-path=x",
        "-javaagent:a.jar",
    ] {
        assert!(parse_args(invalid).is_err(), "{invalid}");
    }
}

#[test]
fn no_identity_from_preferences() {
    let t = Temp::new();
    fs::write(
        t.file(),
        br#"{"offline_nickname":"Legacy","license_selected":true,"auto_launch":true}"#,
    )
    .unwrap();
    let reply = t.call("load", Value::Null, 8192);
    assert!(reply["profile"].is_null());
    assert!(reply["settings"].get("offline_nickname").is_none());
    for s in [
        "--username Test",
        "--accessToken invalid",
        "-Dauth.uuid=1",
        "-Dfabric.gameVersion=1",
        "-Duser.name=test",
        "--demo",
    ] {
        assert!(parse_args(s).is_err());
    }
}
