use super::*;
use std::time::{SystemTime, UNIX_EPOCH};
static SESSION: Mutex<Option<File>> = Mutex::new(None);
fn now() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
}
const MARKER: &str = "HsW Launcher session v1";
pub(super) fn create(dir: &Path) -> Result<File> {
    metadata(dir)?;
    fs::create_dir_all(dir).map_err(io)?;
    let mut own = vec![];
    for f in fs::read_dir(dir).map_err(io)? {
        let f = f.map_err(io)?;
        let name = f.file_name().to_string_lossy().into_owned();
        if !f.file_type().map_err(io)?.is_file()
            || !name
                .strip_prefix("hsw-")
                .and_then(|s| s.strip_suffix(".log"))
                .is_some_and(|n| n.len() == 20 && n.bytes().all(|b| b.is_ascii_digit()))
        {
            continue;
        }
        let mut buf = [0u8; MARKER.len()];
        if File::open(f.path())
            .and_then(|mut f| f.read_exact(&mut buf))
            .is_ok()
            && buf == MARKER.as_bytes()
        {
            own.push(f.path())
        }
    }
    let mut out = fresh(&dir.join(format!("hsw-{:020}.log", now())))?;
    writeln!(out, "{MARKER}").map_err(io)?;
    own.sort();
    for path in own.iter().take(own.len().saturating_sub(19)) {
        fs::remove_file(path).map_err(io)?
    }
    Ok(out)
}
pub(super) fn open(root: &Path) {
    if metadata(root).is_err() {
        return;
    }
    *SESSION.lock().unwrap() = create(&root.join("logs")).ok();
    log(json!({"event":"start","version":VERSION}));
}
pub(super) fn close() {
    log(json!({"event":"end"}));
    SESSION.lock().unwrap().take();
}
pub(in crate::install) fn log(mut v: Value) {
    if let Some(f) = SESSION.lock().unwrap().as_mut() {
        v["time_ms"] = json!(now() / 1_000_000);
        let _ = writeln!(f, "{v}");
    }
}
fn sanitize(line: &str) -> String {
    let lower = line.to_ascii_lowercase();
    if [
        "xtoken",
        "xbl3.0",
        "rpsticket",
        "code_verifier",
        "code=",
        "xsts",
        "identitytoken",
        "client_secret",
        "refresh_token",
        "password",
        "pwd=",
        "passphrase",
        "access_key",
        "auth=",
        "authkey",
        "auth_key",
        "privatekey",
        "proxyuser",
        "session=",
        "session_id",
        "passwd",
        "secret",
        "token",
        "bearer",
        "authorization",
        "sessionid",
        "cookie",
        "api-key",
        "api_key",
        "apikey",
        "credential",
        "private_key",
        "accesskey",
        "xuid",
        "--username",
        "-duser.",
        "https://",
        "http://",
    ]
    .iter()
    .any(|x| lower.contains(x))
    {
        return "[…]".into();
    }
    let s = line.replace('\0', "�");
    if let Some(home) = std::env::var_os("HOME")
        .and_then(|s| s.into_string().ok())
        .filter(|s| !s.is_empty())
    {
        s.replace(&home, "~")
    } else {
        s
    }
}
// One OS pipe for both streams. Keep only the tail and discard a cut first line.
pub(super) fn drain(mut reader: impl Read) -> (String, bool) {
    const LIMIT: usize = 256 * 1024;
    let mut tail = std::collections::VecDeque::with_capacity(LIMIT);
    let mut buf = [0; 16384];
    let mut truncated = false;
    loop {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                let drop = (tail.len() + n).saturating_sub(LIMIT);
                if drop > 0 {
                    truncated = true;
                    tail.drain(..drop);
                }
                tail.extend(&buf[..n])
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    let bytes = tail.make_contiguous();
    let bytes = if truncated {
        bytes
            .iter()
            .position(|b| *b == b'\n')
            .map_or(&[][..], |i| &bytes[i + 1..])
    } else {
        bytes
    };
    (
        String::from_utf8_lossy(bytes)
            .lines()
            .map(sanitize)
            .collect::<Vec<_>>()
            .join("\n"),
        truncated,
    )
}
