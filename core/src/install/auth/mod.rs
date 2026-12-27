// Platform calls are synchronous on the worker, except the browser handoff.
mod oauth;
mod services;
use super::{game::session::log, CANCEL, RUNNING};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    ffi::{c_char, CStr, CString},
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex, OnceLock,
    },
    time::{Duration, Instant},
};
type Result<T> = std::result::Result<T, &'static str>;
const MS: &str = "https://login.microsoftonline.com/consumers/oauth2/v2.0";
const SCOPE: &str = "XboxLive.signin offline_access";
type Native = extern "C" fn(i32, *const u8, usize, *mut u8, usize) -> i32;
static PLATFORM: OnceLock<Native> = OnceLock::new();
static SESSION: Mutex<Option<Session>> = Mutex::new(None);
static AGAIN: AtomicBool = AtomicBool::new(false);
static ACTIVE: AtomicBool = AtomicBool::new(false);
#[no_mangle]
pub extern "C" fn hsw_auth_platform(f: Native) {
    let _ = PLATFORM.set(f);
}
fn native(op: i32, input: &[u8]) -> Result<Vec<u8>> {
    let mut data = vec![0; 65536];
    let n = PLATFORM.get().ok_or("authStorage")?(
        op,
        input.as_ptr(),
        input.len(),
        data.as_mut_ptr(),
        data.len(),
    );
    match n {
        -1 => Err("authMissing"),
        -2 => Err("authKey"),
        -3 => Err("authCorrupt"),
        -4 => Err("authBrowser"),
        -5 => Err("authWrite"),
        n if n >= 0 && n as usize <= data.len() => {
            data.truncate(n as usize);
            Ok(data)
        }
        _ => Err("authStorage"),
    }
}
fn check_cancel(cancel: &AtomicBool) -> Result<()> {
    if cancel.load(Ordering::Acquire) {
        Err("authCancel")
    } else {
        Ok(())
    }
}
fn event(stage: &str, status: &str) {
    log(json!({"event":"auth","stage":stage,"status":status}))
}
fn client() -> Result<&'static str> {
    let id = "f1f1a462-2821-42f7-accd-a564d0f8af09";
    if id.len() != 36
        || !id.bytes().enumerate().all(|(i, b)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        })
    {
        return Err("authRegistration");
    }
    Ok(id)
}
#[derive(Serialize, Deserialize)]
struct Binding {
    client: String,
    uuid: String,
    name: String,
    refresh: String,
}
impl Binding {
    fn id(&self) -> [u8; 32] {
        use sha2::{Digest, Sha256};
        Sha256::digest(self.refresh.as_bytes()).into()
    }
    fn profile(&self) -> Value {
        json!({"kind":"license","nickname":self.name,"uuid":self.uuid,"ready":true})
    }
    fn read() -> Result<Self> {
        let data = native(3, &[])?;
        let b: Self = serde_json::from_slice(&data).map_err(|_| "authCorrupt")?;
        if b.client != client()? {
            return Err("authAgain");
        }
        Ok(b)
    }
    fn save(&self, rotate: bool) -> Result<()> {
        let bytes = serde_json::to_vec(self).map_err(|_| "authWrite")?;
        native(if rotate { 4 } else { 5 }, &bytes)?;
        Ok(())
    }
}
struct Session {
    access: String,
    xuid: String,
    id: [u8; 32],
    expires: Instant,
}
impl Session {
    fn valid(&self, b: &Binding) -> bool {
        self.id == b.id() && Instant::now() < self.expires
    }
}
fn renew(previous: Option<&Binding>, cancel: &AtomicBool) -> Result<Binding> {
    let id = client()?;
    let form = if let Some(b) = previous {
        oauth::form(&[
            ("grant_type", "refresh_token"),
            ("client_id", id),
            ("refresh_token", &b.refresh),
            ("scope", SCOPE),
        ])
    } else {
        oauth::interactive(id, cancel)?
    };
    let mut transport = services::Live(crate::http::Client::default(), cancel);
    let (b, s) = services::exchange(&mut transport, id, form, previous)?;
    check_cancel(cancel)?;
    b.save(previous.is_none())?;
    *SESSION.lock().unwrap() = Some(s);
    AGAIN.store(false, Ordering::Release);
    Ok(b)
}
pub(super) fn clear() {
    *SESSION.lock().unwrap() = None;
    AGAIN.store(false, Ordering::Release)
}
pub(super) fn credentials(force: bool) -> Result<(Value, String, String, String)> {
    if AGAIN.load(Ordering::Acquire) {
        return Err("authAgain");
    }
    let mut b = Binding::read()?;
    // Update and Play each require a fresh service check. Never trust stored profile fields.
    if force
        || !SESSION
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|s| s.valid(&b))
    {
        let result = renew(Some(&b), &CANCEL);
        event("refresh", result.as_ref().err().copied().unwrap_or("ok"));
        if matches!(result, Err("authAgain")) {
            AGAIN.store(true, Ordering::Release)
        }
        b = result?;
    }
    let cached = SESSION.lock().unwrap();
    let s = cached.as_ref().filter(|s| s.valid(&b)).ok_or("authAgain")?;
    Ok((b.profile(), s.access.clone(), s.xuid.clone(), b.client))
}
pub(super) fn redact(s: String) -> String {
    if let Some(session) = SESSION.lock().unwrap().as_ref() {
        s.replace(&session.access, "[…]")
    } else {
        s
    }
}
fn action(root: &Path, op: &str) -> Result<Value> {
    if root.is_symlink() {
        return Err("authWrite");
    }
    match op {
        "status" => {
            let b = Binding::read()?;
            if AGAIN.load(Ordering::Acquire) {
                return Err("authAgain");
            }
            Ok(b.profile())
        }
        "login" => Ok(renew(None, &CANCEL)?.profile()),
        "unlink" => {
            native(6, &[])?;
            clear();
            Ok(Value::Null)
        }
        _ => Err("request"),
    }
}
#[no_mangle]
pub extern "C" fn hsw_auth_begin() -> bool {
    if !super::hsw_begin() {
        return false;
    }
    ACTIVE.store(true, Ordering::Release);
    true
}
#[no_mangle]
pub unsafe extern "C" fn hsw_auth(root: *const c_char, operation: *const c_char) -> *mut c_char {
    if root.is_null() || operation.is_null() {
        if ACTIVE.swap(false, Ordering::AcqRel) {
            RUNNING.store(false, Ordering::Release)
        }
        return std::ptr::null_mut();
    }
    let reply = if !ACTIVE.swap(false, Ordering::AcqRel) {
        json!({"error":"busy"})
    } else {
        let op = CStr::from_ptr(operation).to_str().unwrap_or("");
        let stage = match op {
            "status" | "login" | "unlink" => op,
            _ => "unknown",
        };
        if op != "status" {
            event(stage, "start")
        }
        let r = CStr::from_ptr(root)
            .to_str()
            .map_err(|_| "authWrite")
            .and_then(|path| action(Path::new(path), op));
        if op != "status" {
            event(stage, r.as_ref().err().copied().unwrap_or("ok"))
        }
        RUNNING.store(false, Ordering::Release);
        match r {
            Ok(p) => json!({"profile":p}),
            Err(e) => json!({"error":e}),
        }
    };
    CString::new(reply.to_string()).unwrap().into_raw()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn registration_and_cancel() {
        assert!(client().is_ok());
        assert_eq!(
            check_cancel(&AtomicBool::new(true)).unwrap_err(),
            "authCancel"
        );
    }
    #[test]
    fn only_public_profile_crosses_ui_boundary() {
        let b = Binding {
            client: "test".into(),
            refresh: "synthetic-private".into(),
            uuid: "a".repeat(32),
            name: "X".into(),
        };
        let v = b.profile();
        assert!(!v.to_string().contains("synthetic-private"));
        assert_eq!(v["uuid"], "a".repeat(32));
        assert_eq!(v["kind"], "license");
    }
}

#[cfg(test)]
mod roundtrip {
    use super::*;
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
    use sha2::{Digest, Sha256};
    use std::io::Write;
    use std::net::TcpStream;
    static CHALLENGE: Mutex<String> = Mutex::new(String::new());
    extern "C" fn sandbox(op: i32, ptr: *const u8, n: usize, out: *mut u8, _: usize) -> i32 {
        if op == 1 {
            for i in 0..64 {
                unsafe { out.add(i).write(i as u8) }
            }
            return 64;
        }
        if op != 2 {
            return -1;
        }
        let raw = unsafe { std::slice::from_raw_parts(ptr, n) };
        let query = form_urlencoded::parse(raw.split(|b| *b == b'?').nth(1).unwrap())
            .collect::<std::collections::BTreeMap<_, _>>();
        if query["code_challenge_method"] != "S256" || query.contains_key("code_verifier") {
            return -4;
        }
        *CHALLENGE.lock().unwrap() = query["code_challenge"].to_string();
        let port = query["redirect_uri"]
            .strip_prefix("http://localhost:")
            .unwrap()
            .strip_suffix("/callback")
            .unwrap()
            .parse::<u16>()
            .unwrap();
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        write!(
            stream,
            "GET /callback?state={}&code=temporary HTTP/1.1\r\nHost: localhost:{port}\r\n\r\n",
            query["state"]
        )
        .unwrap();
        0
    }
    #[test]
    fn pkce_roundtrip_only_loopback() {
        assert!(PLATFORM.set(sandbox).is_ok());
        let data = oauth::interactive("synthetic", &AtomicBool::new(false)).unwrap();
        let fields =
            form_urlencoded::parse(data.as_bytes()).collect::<std::collections::BTreeMap<_, _>>();
        assert_eq!(fields["code"], "temporary");
        assert!(!fields.contains_key("client_secret"));
        assert_eq!(fields["code_verifier"].len(), 43);
        assert_eq!(
            URL_SAFE_NO_PAD.encode(Sha256::digest(fields["code_verifier"].as_bytes())),
            *CHALLENGE.lock().unwrap()
        );
    }
}
