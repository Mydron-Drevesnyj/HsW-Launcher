use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum Theme {
    Auto,
    Light,
    Dark,
}

fn decode_theme<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Theme, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Stored {
        Mode(Theme),
        Legacy(bool),
    }
    Ok(match Stored::deserialize(deserializer)? {
        Stored::Mode(mode) => mode,
        Stored::Legacy(true) => Theme::Dark,
        Stored::Legacy(false) => Theme::Light,
    })
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(default)]
struct Settings {
    auto_launch: bool,
    #[serde(alias = "dark_theme", deserialize_with = "decode_theme")]
    theme: Theme,
    language: String,
    java_mode: String,
    java_path: Option<String>,
    memory_mb: u64,
    jvm_arguments: String,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            auto_launch: true,
            theme: Theme::Auto,
            language: "ru".into(),
            java_mode: "automatic".into(),
            java_path: None,
            memory_mb: 1024,
            jvm_arguments: String::new(),
        }
    }
}

#[derive(Deserialize)]
pub struct Request {
    op: String,

    root: PathBuf,
    physical_mb: u64,
    settings: Option<Settings>,
    memory: Option<String>,
    slider: Option<f64>,
}
fn ticks(limit: u64) -> Vec<u64> {
    let mut points: Vec<_> = [512, 1024, 2048, 4096, 8192, 16384, 32768]
        .into_iter()
        .filter(|&n| n < limit)
        .collect();
    points.push(limit);
    points
}
fn interpolate(points: &[u64], position: f64) -> u64 {
    let pos = position.clamp(0., (points.len() - 1) as f64);
    let i = pos as usize;
    let start = points[i];
    start
        + ((points.get(i + 1).copied().unwrap_or(start) - start) as f64 * pos.fract()).round()
            as u64
}
fn position(points: &[u64], value: u64) -> f64 {
    for (i, pair) in points.windows(2).enumerate() {
        if value <= pair[1] {
            return i as f64 + value.saturating_sub(pair[0]) as f64 / (pair[1] - pair[0]) as f64;
        }
    }
    (points.len() - 1) as f64
}

fn memory(text: &str, limit: u64) -> Result<u64, &'static str> {
    if !text.bytes().all(|c| c.is_ascii_digit()) {
        return Err("memory");
    }
    text.parse::<u64>()
        .ok()
        .filter(|n| (512..=limit).contains(n))
        .ok_or("memory")
}

// No shell expansion or execution. Preview only safe values, not arbitrary properties.
fn arguments(text: &str) -> Result<String, &'static str> {
    parse_args(text).map(|a| a.0)
}
fn parse_args(text: &str) -> Result<(String, Vec<String>), &'static str> {
    if text.chars().count() > 255 {
        return Err("length");
    }
    let lower = text.to_ascii_lowercase();
    if lower.contains("-xmx") || lower.contains("-xx:maxheapsize") || lower.contains("-xx:flags=") {
        return Err("duplicate");
    }
    if [
        "password",
        "passwd",
        "token",
        "authorization",
        "secret",
        "api_key",
        "apikey",
        "credential",
        "privatekey",
        "bearer",
        "sessionid",
        "api-key",
        "accesskey",
        "auth=",
        "pwd=",
        "access_key",
        "private_key",
        "passphrase",
        "cookie",
        "proxyuser",
        "authkey",
        "auth_key",
    ]
    .iter()
    .any(|s| lower.contains(s))
    {
        return Err("sensitive");
    }
    let mut parts = Vec::new();
    let mut quote = None;
    let mut start = None;
    for (i, c) in text.char_indices() {
        if c.is_control() {
            return Err("arguments");
        }
        if let Some(q) = quote {
            if q == c {
                quote = None
            }
            continue;
        }
        if c.is_whitespace() {
            if let Some(j) = start.take() {
                parts.push(&text[j..i]);
            }
        } else {
            start.get_or_insert(i);
            if c == '"' || c == '\'' {
                quote = Some(c)
            }
        }
    }
    if quote.is_some() {
        return Err("arguments");
    }
    if let Some(j) = start {
        parts.push(&text[j..]);
    }
    let mut preview = Vec::new();
    let mut argv = Vec::new();
    for part in parts {
        if !part.starts_with('-') || part.len() < 2 {
            return Err("arguments");
        }
        let (key, value) = part.split_once('=').unwrap_or((part, ""));
        if !key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-._:+".contains(c))
        {
            return Err("arguments");
        }
        // Never accept a Java launcher option or a second source of arguments.
        let property = key.strip_prefix("-D").filter(|k| {
            !k.is_empty()
                && k.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        });
        let permitted = property.is_some_and(|k| {
            matches!(
                k,
                "file.encoding" | "user.language" | "user.country" | "java.awt.headless"
            )
        });
        if !permitted
            && !matches!(
                part,
                "-ea"
                    | "-da"
                    | "-esa"
                    | "-dsa"
                    | "-XX:+UseG1GC"
                    | "-XX:+UseZGC"
                    | "-XX:+UseSerialGC"
                    | "-XX:+UseParallelGC"
                    | "-XX:+UseStringDeduplication"
                    | "-XX:+AlwaysPreTouch"
                    | "-XX:+UseCompactObjectHeaders"
            )
            && ![
                "-Xms",
                "-Xss",
                "-XX:ActiveProcessorCount=",
                "-XX:MaxGCPauseMillis=",
            ]
            .iter()
            .any(|prefix| {
                part.strip_prefix(prefix).is_some_and(|v| {
                    let n = if prefix.starts_with("-X") && !prefix.starts_with("-XX") {
                        v.strip_suffix(['m', 'M', 'k', 'K', 'g', 'G']).unwrap_or(v)
                    } else {
                        v
                    };
                    !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())
                })
            })
        {
            return Err("arguments");
        }
        let mut q = None;
        argv.push(
            part.chars()
                .filter(|c| {
                    if q == Some(*c) {
                        q = None;
                        false
                    } else if q.is_none() && matches!(*c, '\'' | '"') {
                        q = Some(*c);
                        false
                    } else {
                        true
                    }
                })
                .collect(),
        );
        if part.contains('=')
            && !matches!(
                key,
                "-Dfile.encoding" | "-Duser.language" | "-Duser.country" | "-Djava.awt.headless"
            )
            && !(key.starts_with("-XX:") && value.bytes().all(|c| c.is_ascii_digit()))
        {
            preview.push(format!("{key}=•••"));
        } else {
            preview.push(part.to_owned())
        }
    }
    Ok((preview.join(" "), argv))
}

fn load(file: &Path) -> Result<Settings, &'static str> {
    if let Ok(meta) = file.symlink_metadata() {
        if !meta.is_file() {
            return Err("read");
        }
        if meta.len() > 1024 * 1024 {
            return Err("corrupt");
        }
    }
    match fs::read(file) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Settings::default()),
        Err(_) => Err("read"),
        Ok(raw) => {
            let s: Settings = serde_json::from_slice(&raw).map_err(|_| "corrupt")?;
            if !matches!(s.language.as_str(), "ru" | "en")
                || !matches!(s.java_mode.as_str(), "automatic" | "manual")
            {
                return Err("corrupt");
            }
            Ok(s)
        }
    }
}
fn save(file: &Path, s: &Settings) -> io::Result<()> {
    let dir = file.parent().unwrap();
    fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(".settings-{}.tmp", std::process::id()));
    let mut options = fs::OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut f = options.open(&tmp)?;
    let result = (|| {
        serde_json::to_writer_pretty(&mut f, s)?;
        f.write_all(b"\n")?;
        f.sync_all()?;
        drop(f);
        fs::rename(&tmp, file)
    })();
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}

pub fn handle(req: Request) -> Value {
    if req.op == "server" {
        return json!({"server":crate::server::status(&req.root,None)});
    }
    if req.op == "managed_java" {
        return crate::java::managed(&req.root);
    }
    let limit = req.physical_mb.min(65536);
    let points = ticks(limit);
    let file = req.root.join("settings.json");
    if req.root.is_symlink() && matches!(req.op.as_str(), "load" | "apply" | "folder") {
        let code = if req.op == "folder" { "folder" } else { "read" };
        return json!({"error":code,"settings":Settings::default(),"limit":limit});
    }
    if req.op == "folder" {
        let folder = req.root.join("minecraft");
        return if !folder.is_symlink() && fs::create_dir_all(&folder).is_ok() {
            json!({"folder":folder})
        } else {
            json!({"error":"folder"})
        };
    }
    let mut error = None;
    let mut s = match req.op.as_str() {
        "defaults" => Settings::default(),
        "load" => load(&file).unwrap_or_else(|e| {
            error = Some(e);
            Settings::default()
        }),
        "preview" | "check" | "apply" => match req.settings {
            Some(s) => s,
            None => return json!({"error":"request"}),
        },
        _ => return json!({"error":"request"}),
    };
    if !matches!(s.language.as_str(), "ru" | "en")
        || !matches!(s.java_mode.as_str(), "automatic" | "manual")
    {
        error = Some("request")
    }
    let raw = if let Some(v) = req.slider {
        interpolate(&points, v).to_string()
    } else {
        req.memory.unwrap_or_else(|| s.memory_mb.to_string())
    };
    if let Ok(n) = memory(&raw, limit) {
        s.memory_mb = n;
    } else {
        error.get_or_insert("memory");
    }
    let extra = arguments(&s.jvm_arguments).unwrap_or_else(|e| {
        error.get_or_insert(e);
        String::new()
    });
    let mut version = None;
    let mut prefix = String::new();
    if s.java_mode == "manual" {
        let path = s.java_path.as_deref().unwrap_or("");
        // Never echo unverified arbitrary field text in the command.
        if req.op != "preview" || !path.is_empty() {
            match crate::java::inspect(path) {
                Ok((exe, v)) => {
                    version = Some(v);
                    s.java_path = Some(exe);
                }
                Err(e) => {
                    error.get_or_insert(e);
                }
            }
        }
        let path = s.java_path.as_deref().unwrap_or("");
        if version.is_some() {
            prefix = format!("\"{path}\" ");
        }
    }
    if req.op == "apply" && error.is_none() {
        if let Err(e) = crate::install::game::check_java(&req.root, version.as_deref()) {
            error = Some(e)
        }
    }
    if req.op == "apply" && error.is_none() {
        let current = load(&file);
        if current == Err("read") {
            error = Some("read");
        } else if current.as_ref().ok() != Some(&s) && save(&file, &s).is_err() {
            error = Some("write");
        }
    }
    let preview = if error.is_none() {
        format!("{prefix}-Xmx{}M {extra}", s.memory_mb)
            .trim_end()
            .to_string()
    } else {
        String::new()
    };
    json!({"settings":s,"error":error,"ticks":points,"limit":limit,"position":position(&points,s.memory_mb),"preview":preview,"version":version})
}

#[cfg(test)]
mod tests;
pub(crate) fn manual_java(root: &Path) -> Result<Option<String>, String> {
    let s = load(&root.join("settings.json"))?;
    if s.java_mode == "manual" {
        Ok(Some(s.java_path.ok_or("manualJava")?))
    } else {
        Ok(None)
    }
}

pub(crate) struct PlayerConfig {
    pub manual: Option<String>,
    pub heap: u64,
    pub extra: Vec<String>,
    pub auto: bool,
}
pub(crate) fn player(root: &Path, physical: u64) -> Result<PlayerConfig, String> {
    let s = load(&root.join("settings.json"))?;
    let manual = if s.java_mode == "manual" {
        Some(s.java_path.ok_or("javaPath")?)
    } else {
        None
    };
    let heap = memory(&s.memory_mb.to_string(), physical.min(65536))?;
    Ok(PlayerConfig {
        manual,
        heap,
        extra: parse_args(&s.jvm_arguments)?.1,
        auto: s.auto_launch,
    })
}
