//! Launch exactly one checked installation on the worker holding RUNNING.
use super::*;
use serde_json::{json, Value};
use std::{
    process::{Command, ExitStatus, Stdio},
    sync::{atomic::AtomicU64, Mutex},
    time::Instant,
};
pub(super) mod session;
use session::log;
static MEMORY: AtomicU64 = AtomicU64::new(0);
#[derive(Clone)]
struct Ready {
    root: PathBuf,
    stamp: String,
    env: Value,
    constraints: Value,
}
static READY: Mutex<Option<Ready>> = Mutex::new(None);
static REPORT: Mutex<String> = Mutex::new(String::new());
const VERSION: &str = "1.8.3";

#[no_mangle]
pub unsafe extern "C" fn hsw_session(root: *const c_char, mb: u64) {
    READY.lock().unwrap().take();
    auth::clear();
    if root.is_null() {
        session::close();
        return;
    }
    MEMORY.store(mb, Ordering::Release);
    if let Ok(path) = CStr::from_ptr(root).to_str() {
        session::open(Path::new(path))
    }
}
#[no_mangle]
pub extern "C" fn hsw_report() -> *mut c_char {
    CString::new(std::mem::take(&mut *REPORT.lock().unwrap()))
        .unwrap()
        .into_raw()
}
fn field<'a>(v: &'a Value, k: &str) -> Result<&'a str> {
    v[k].as_str()
        .filter(|s| !s.is_empty())
        .ok_or("metadata".into())
}
fn allowed(rule: &Value, os: &str, arch: &str) -> Result<bool> {
    let Some(rules) = rule.get("rules") else {
        return Ok(true);
    };
    let mut enabled = false;
    for r in rules.as_array().ok_or("rules")? {
        let platform = &r["os"];
        if platform["name"].as_str().is_some_and(|x| x != os)
            || platform["arch"]
                .as_str()
                .is_some_and(|x| x != arch && !(arch == "aarch64" && x == "arm64"))
        {
            continue;
        }
        if platform.get("version").is_some() || platform.get("versionRange").is_some() {
            return Err("rules".into());
        }
        if let Some(features) = r.get("features") {
            if features
                .as_object()
                .ok_or("rules")?
                .values()
                .any(|v| v != false)
            {
                continue;
            }
        }
        enabled = match field(r, "action")? {
            "allow" => true,
            "disallow" => false,
            _ => return Err("rules".into()),
        };
    }
    Ok(enabled)
}
fn expand(input: &str, vars: &BTreeMap<&str, String>) -> Result<String> {
    let mut out = String::new();
    let mut rest = input;
    while let Some((left, right)) = rest.split_once("${") {
        out.push_str(left);
        let (k, after) = right.split_once('}').ok_or("metadata")?;
        out.push_str(vars.get(k).ok_or("metadata")?);
        rest = after;
    }
    out.push_str(rest);
    Ok(out)
}
fn arguments(rows: &Value, vars: &BTreeMap<&str, String>) -> Result<Vec<String>> {
    let os = match std::env::consts::OS {
        "macos" => "osx",
        x => x,
    };
    let mut out = vec![];
    for row in rows.as_array().ok_or("metadata")? {
        if !allowed(row, os, std::env::consts::ARCH)? {
            continue;
        }
        let v = row.get("value").unwrap_or(row);
        for s in v
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_else(|| std::slice::from_ref(v))
        {
            out.push(expand(s.as_str().ok_or("metadata")?, vars)?)
        }
    }
    Ok(out)
}
// Fail closed on missing, duplicated or overridden identity options in a game profile.
fn check_identity_args(args: &[String], vars: &BTreeMap<&str, String>) -> Result<()> {
    for (flag, key) in [
        ("--username", "auth_player_name"),
        ("--uuid", "auth_uuid"),
        ("--accessToken", "auth_access_token"),
        ("--clientId", "clientid"),
        ("--xuid", "auth_xuid"),
    ] {
        let value = vars
            .get(key)
            .filter(|s| !s.is_empty())
            .ok_or("authProfile")?;
        let mut matches = args
            .iter()
            .enumerate()
            .filter(|(_, arg)| arg.split('=').next() == Some(flag));
        let (i, arg) = matches.next().ok_or("metadata")?;
        if arg != flag || args.get(i + 1) != Some(value) || matches.next().is_some() {
            return Err("metadata".into());
        }
    }
    if args
        .iter()
        .any(|s| matches!(s.split('=').next(), Some("--demo" | "--session")))
    {
        return Err("metadata".into());
    }
    Ok(())
}
fn classpath(m: &Manifest, env: &Value) -> Result<String> {
    let mut seen = std::collections::BTreeSet::new();
    let client = format!("minecraft/versions/{0}/{0}.jar", field(env, "minecraft")?);
    let mut paths = vec![];
    for item in env["classpath"].as_array().ok_or("metadata")? {
        let rel = item.as_str().ok_or("metadata")?;
        if (rel != client && !rel.starts_with("minecraft/libraries/"))
            || !rel.ends_with(".jar")
            || m.get(rel).is_none()
        {
            return Err("gameFiles".into());
        }
        if seen.insert(rel) {
            paths.push(rel.strip_prefix("minecraft/").ok_or("metadata")?)
        }
    }
    if !seen.contains(client.as_str()) || !paths.iter().any(|s| s.contains("/fabric-loader/")) {
        return Err("gameFiles".into());
    }
    std::env::join_paths(paths)
        .map_err(|_| "gameFiles")?
        .into_string()
        .map_err(|_| "unsafe".into())
}
fn fingerprint(job: &mut Job, m: &Manifest) -> Result<String> {
    let mut hash = Sha256::new();
    hash.update(m.kit.as_bytes());

    let dir = job.path("minecraft/mods")?;
    let mut files = vec![];
    for f in fs::read_dir(dir).map_err(io)? {
        let p = f.map_err(io)?.path();
        if p.extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("jar") || e.eq_ignore_ascii_case("disabled"))
        {
            files.push(p)
        }
    }
    files.sort();
    for path in files {
        let info = metadata(&path)?.filter(|v| v.is_file()).ok_or("modJar")?;
        hash.update(path.as_os_str().as_encoded_bytes());
        hash.update(info.len().to_le_bytes());
        let mut file = File::open(path).map_err(io)?;
        let mut chunk = [0; CHUNK];
        loop {
            job.stop()?;
            let n = file.read(&mut chunk).map_err(io)?;
            if n == 0 {
                break;
            }
            hash.update(&chunk[..n])
        }
    }
    Ok(format!("{:x}", hash.finalize()))
}
fn compatible(env: &Value, constraints: &Value, version: &str) -> bool {
    env["java_major"]
        .as_u64()
        .is_some_and(|major| version.split('.').next() == Some(&major.to_string()))
        && crate::resolve::allowed(constraints, "java", version).unwrap_or(false)
}

pub(crate) fn check_java(
    root: &Path,
    manual: Option<&str>,
) -> std::result::Result<(), &'static str> {
    let lock = READY.lock().unwrap();
    let Some(ready) = lock.as_ref().filter(|r| r.root == root) else {
        return Ok(());
    };
    let version = match manual {
        Some(v) => v.to_owned(),
        None => {
            crate::java::inspect(
                root.join("java/Zulu.jre/Contents/Home/bin/java")
                    .to_str()
                    .ok_or("javaPath")?,
            )?
            .1
        }
    };
    if compatible(&ready.env, &ready.constraints, &version) {
        Ok(())
    } else {
        Err("javaMismatch")
    }
}
struct Game {
    command: Command,
    ready: Ready,
    label: String,
    auto: bool,
}
fn configure(
    root: &Path,
    full: bool,
    prepared: Option<Ready>,
    emit: &mut dyn FnMut(&str, i32),
) -> Result<Game> {
    let source = Local::new(false);
    let mut job = Job::new(root, &source, &CANCEL, emit);
    job.stop()?;
    let player = crate::settings::player(root, MEMORY.load(Ordering::Acquire))?;
    if exists(&job.work("plan")?)? || exists(&job.work("next")?)? {
        return Err("journal".into());
    }
    let read = Instant::now();
    let m = job.installed()?.ok_or("gameFiles")?;
    let manifest_us = read.elapsed().as_micros();
    let check = Instant::now();
    let component = |key: &str| m.components.get(key).ok_or("gameFiles");
    let mc = component("minecraft")?;
    let loader = component("fabric_loader")?;
    if !m.kit.starts_with("net-") || !m.components.contains_key("mods_source") {
        return Err("gameFiles".into());
    }
    for id in ["b173", "fabric-api"] {
        let path = component(&format!("mod.{id}.path"))?;
        if !path.starts_with("minecraft/mods/") || m.get(path).is_none() {
            return Err("gameFiles".into());
        }
    }
    let dir = job.path("minecraft")?;
    let config = format!("minecraft/versions/{mc}/environment.json");
    let exe = "java/Zulu.jre/Contents/Home/bin/java";
    let manual = player.manual.is_some();
    let java = if let Some(user) = player.manual {
        user
    } else {
        if m.get(exe).is_none() {
            return Err("javaPath".into());
        }
        job.path(exe)?.to_string_lossy().into_owned()
    };
    let (binary, version) = crate::java::inspect(&java)?;
    let mut signature = Sha256::new();
    let mods_stamp = fingerprint(&mut job, &m)?;
    let mut last_bucket = "";
    for e in &m.files {
        job.stop()?;
        // Parent mtimes catch removal or replacement without opening every asset at Play.
        if e.path.starts_with("minecraft/assets/objects/") {
            let bucket = e.path.rsplit_once('/').ok_or("metadata")?.0;
            if bucket != last_bucket {
                let info = metadata(&job.path(bucket)?)?
                    .filter(|v| v.is_dir())
                    .ok_or("gameFiles")?;
                let time = info
                    .modified()
                    .map_err(io)?
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_err(|_| "gameFiles")?;
                signature.update(time.as_nanos().to_le_bytes());
                last_bucket = bucket;
            }
        }
        // The installer has just verified all files. Play only rechecks the launch surface.
        if !full && e.path.starts_with("minecraft/assets/objects/") {
            continue;
        }
        let path = job.path(&e.path)?;
        if full && !job.inspect(e, &path, None, true)? {
            return Err("gameFiles".into());
        }
        if e.path.starts_with("minecraft/assets/objects/") {
            continue;
        }
        let attr = metadata(&path)?
            .filter(|v| v.is_file() && v.len() == e.size)
            .ok_or("gameFiles")?;
        if e.path.starts_with("minecraft/mods/") {
            continue;
        }
        signature.update(e.path.as_bytes());
        signature.update(e.checksum.as_bytes());
        if let Some(stamp) = verification::stamp(&attr) {
            signature.update(serde_json::to_vec(&stamp).map_err(|_| "metadata")?);
        } else if !full && !job.inspect(e, &path, None, true)? {
            return Err("gameFiles".into());
        }
    }
    signature.update(mods_stamp);
    let stamp = format!("{:x}", signature.finalize());
    if prepared
        .as_ref()
        .is_some_and(|r| r.root != root || r.stamp != stamp)
    {
        return Err("changed".into());
    }
    let checked = |path: &str| -> Result<PathBuf> {
        m.get(path).ok_or("gameFiles")?;
        job.path(path)
    };
    let from_ready = prepared.is_some();
    let (env, constraints) = if let Some(r) = prepared {
        (r.env, r.constraints)
    } else {
        let mut mods = vec![];
        for e in m
            .files
            .iter()
            .filter(|e| e.path.starts_with("minecraft/mods/") && e.path.ends_with(".jar"))
        {
            mods.extend(
                crate::resolve::jar::inspect(&checked(&e.path)?)
                    .map_err(|_| "modJar")?
                    .into_iter()
                    .filter(|m| m.environment != "server"),
            );
        }
        (read_json(&checked(&config)?)?, json!({"constraints":mods}))
    };
    if env["status"] != "complete" || env["minecraft"] != *mc || env["fabric_loader"] != *loader {
        return Err("gameFiles".into());
    }
    let main = field(&env, "mainClass")?;
    let fabric: Value = read_json(&checked(&format!("minecraft/versions/{mc}/fabric.json"))?)?;
    if fabric["mainClass"] != main || !main.starts_with("net.fabricmc.") {
        return Err("metadata".into());
    }
    if !compatible(&env, &constraints, &version) {
        return Err("javaMismatch".into());
    }
    let assets = field(&env, "assets")?;
    checked(&format!("minecraft/assets/indexes/{assets}.json"))?;
    let logging = &env["logging"]["client"];
    let log_cfg = checked(&format!(
        "minecraft/assets/log_configs/{}",
        field(&logging["file"], "id")?
    ))?;
    for name in [
        "logs",
        "mods",
        "config",
        "saves",
        "screenshots",
        "resourcepacks",
        "crash-reports",
        "options.txt",
    ] {
        job.path(&format!("minecraft/{name}"))?;
    }
    let natives = job.path("minecraft/.hsw-natives")?;
    for name in ["java", "jna", "lwjgl", "netty"] {
        fs::create_dir_all(job.path(&format!("minecraft/.hsw-natives/{name}"))?).map_err(io)?;
    }
    let (profile, access, xuid, client) = auth::credentials(from_ready)?;
    if access.is_empty() || xuid.is_empty() {
        return Err("authAgain".into());
    }
    let vars = BTreeMap::from([
        ("natives_directory", natives.to_string_lossy().into_owned()),
        ("classpath", classpath(&m, &env)?),
        ("launcher_name", "HsW Launcher".into()),
        ("launcher_version", VERSION.into()),
        ("auth_player_name", field(&profile, "nickname")?.into()),
        ("auth_uuid", field(&profile, "uuid")?.into()),
        ("version_name", mc.clone()),
        ("game_directory", dir.to_string_lossy().into_owned()),
        (
            "assets_root",
            dir.join("assets").to_string_lossy().into_owned(),
        ),
        ("assets_index_name", assets.into()),
        ("auth_access_token", access),
        ("auth_xuid", xuid),
        ("clientid", client),
        ("version_type", "release".into()),
        ("path", log_cfg.to_string_lossy().into_owned()),
    ]);
    let mut jvm = arguments(&env["arguments"]["jvm"], &vars)?;
    if jvm
        .iter()
        .any(|s| s.to_ascii_lowercase().starts_with("-xmx"))
        || jvm.iter().filter(|s| *s == "-cp").count() != 1
    {
        return Err("arguments".into());
    }
    if cfg!(target_os = "macos") && !jvm.iter().any(|s| s == "-XstartOnFirstThread") {
        jvm.push("-XstartOnFirstThread".into())
    }
    jvm.push(expand(field(logging, "argument")?, &vars)?);
    jvm.push(format!("-Xmx{}M", player.heap));
    jvm.extend(player.extra);
    let args = arguments(&env["arguments"]["game"], &vars)?;
    check_identity_args(&args, &vars)?;
    let mut command = Command::new(binary);
    command
        .current_dir(dir)
        .args(jvm)
        .arg(main)
        .args(args)
        .stdin(Stdio::null());
    for key in [
        "JAVA_TOOL_OPTIONS",
        "_JAVA_OPTIONS",
        "JDK_JAVA_OPTIONS",
        "CLASSPATH",
    ] {
        command.env_remove(key);
    }
    log(
        json!({"event":"configuration","manifest_us":manifest_us,"launch_us":check.elapsed().as_micros(),"play":from_ready,"checks":job.stats,"java":version,"manual":manual,"heap_mb":player.heap,"minecraft":mc,"loader":loader,"hsw":component("mod.b173")?,"api":component("mod.fabric-api")?}),
    );
    Ok(Game {
        command,
        ready: Ready {
            root: root.into(),
            env,
            constraints,
            stamp,
        },
        label: format!("full|{mc}|{loader}"),
        auto: player.auto,
    })
}

fn classify(status: ExitStatus, out: &str) -> (&'static str, Option<i32>) {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(s) = status.signal() {
            return ("signal", Some(s));
        }
    }
    let kind = if status.success() {
        "normal"
    } else if out.contains("OutOfMemoryError") || out.contains("Could not reserve enough space") {
        "oom"
    } else if out.contains("Incompatible mods") || out.contains("Mod resolution failed") {
        "modConflict"
    } else if out.contains("Could not create the Java Virtual Machine")
        || out.contains("Error occurred during initialization of VM")
    {
        "jvm"
    } else if out.contains("net.fabricmc.loader.impl.FormattedException")
        || out.contains("Failed to start Fabric")
    {
        "fabricError"
    } else {
        "crash"
    };
    (kind, status.code())
}
fn execute(
    mut cmd: Command,
    cancel: &AtomicBool,
    emit: &mut dyn FnMut(&str, i32),
) -> Result<String> {
    let (reader, writer) = std::io::pipe().map_err(io)?;
    cmd.stdout(Stdio::from(writer.try_clone().map_err(io)?))
        .stderr(Stdio::from(writer));
    let start = Instant::now();
    REPORT.lock().unwrap().clear();
    if cancel.load(Ordering::Acquire) {
        return Err("cancel".into());
    }
    let mut child = cmd.spawn().map_err(|e| {
        if e.kind() == std::io::ErrorKind::PermissionDenied {
            "javaExec"
        } else {
            "spawn"
        }
    })?;
    drop(cmd);
    emit("playing", -1);
    log(json!({"event":"spawn","pid":child.id(),"ms":start.elapsed().as_millis()}));
    let (output, truncated) = session::drain(reader);
    let output = auth::redact(output);
    let status = child.wait().map_err(|_| "wait")?;
    let (kind, code) = classify(status, &output);
    log(json!({"event":"exit","kind":kind,"code":code,"duration_ms":start.elapsed().as_millis()}));
    if status.success() {
        return Ok("returned".into());
    }
    *REPORT.lock().unwrap() =
        json!({"kind":kind,"code":code,"output":output,"truncated":truncated}).to_string();
    Ok("gameCrash".into())
}
pub(super) fn run(root: &Path, play: bool, emit: &mut dyn FnMut(&str, i32)) -> Result<String> {
    let previous = READY.lock().unwrap().take();
    if play && previous.is_none() {
        return Err("changed".into());
    }
    if !play {
        auth::credentials(true)?;
        crate::settings::player(root, MEMORY.load(Ordering::Acquire))?;
        real::run(root, &CANCEL, emit)?;
    }
    emit("launchCheck", -1);
    let game = match configure(root, false, previous.clone().filter(|_| play), emit) {
        Err(e) if e.starts_with("auth") && play => {
            *READY.lock().unwrap() = previous;
            return Err(e);
        }
        r => r?,
    };
    if CANCEL.load(Ordering::Acquire) {
        return Err("cancel".into());
    }
    emit(&game.label, -1);
    if !play && !game.auto {
        *READY.lock().unwrap() = Some(game.ready);
        return Ok("play".into());
    }
    emit("starting", -1);
    execute(game.command, &CANCEL, emit)
}

#[cfg(test)]
mod tests;
