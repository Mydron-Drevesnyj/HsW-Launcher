use super::*;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD as B64, Engine};
use sha2::{Digest, Sha256};
use std::{
    io::{Read, Write},
    net::TcpListener,
    thread,
};

pub(super) fn form(fields: &[(&str, &str)]) -> String {
    form_urlencoded::Serializer::new(String::new())
        .extend_pairs(fields.iter().copied())
        .finish()
}
fn callback(raw: &[u8], host: &str, state: &str) -> Option<Result<String>> {
    let mut headers = [httparse::EMPTY_HEADER; 64];
    let mut req = httparse::Request::new(&mut headers);
    if !req.parse(raw).ok()?.is_complete() || req.method != Some("GET") {
        return None;
    }
    let mut hosts = req
        .headers
        .iter()
        .filter(|h| h.name.eq_ignore_ascii_case("host"));
    if hosts.next()?.value != host.as_bytes() || hosts.next().is_some() {
        return None;
    }
    let query = req.path?.strip_prefix("/callback?")?;
    let mut fields = std::collections::BTreeMap::new();
    for (k, v) in form_urlencoded::parse(query.as_bytes()) {
        if fields.insert(k, v).is_some() {
            return None;
        }
    }
    if fields.get("state")? != state {
        return None;
    }
    if let Some(err) = fields.get("error") {
        return Some(Err(match err.as_ref() {
            "access_denied" => "authCancel",
            "unauthorized_client" | "invalid_client" => "authRegistration",
            _ => "authMicrosoft",
        }));
    }
    Some(
        fields
            .get("code")
            .filter(|s| !s.is_empty() && s.len() <= 8192)
            .map(|s| s.to_string())
            .ok_or("authMicrosoft"),
    )
}
fn listen(socket: TcpListener, state: &str, end: Instant, cancel: &AtomicBool) -> Result<String> {
    socket.set_nonblocking(true).map_err(|_| "authBrowser")?;
    let host = format!(
        "localhost:{}",
        socket.local_addr().map_err(|_| "authBrowser")?.port()
    );
    while Instant::now() < end {
        check_cancel(cancel)?;
        let (mut stream, _) = match socket.accept() {
            Ok(x) => x,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(40));
                continue;
            }
            Err(_) => return Err("authBrowser"),
        };
        stream.set_nonblocking(false).map_err(|_| "authBrowser")?;
        stream
            .set_read_timeout(Some(Duration::from_millis(250)))
            .map_err(|_| "authBrowser")?;
        stream
            .set_write_timeout(Some(Duration::from_millis(250)))
            .map_err(|_| "authBrowser")?;
        let mut raw = [0u8; 16384];
        let mut used = 0;
        let bound = end.min(Instant::now() + Duration::from_secs(2));
        while used < raw.len() && Instant::now() < bound {
            check_cancel(cancel)?;
            match stream.read(&mut raw[used..]) {
                Ok(0) | Err(_) => break,
                Ok(n) => used += n,
            }
            if raw[..used].windows(4).any(|s| s == b"\r\n\r\n") {
                break;
            }
        }
        let result = callback(&raw[..used], &host, state);
        let status = if result.is_some() {
            "200 OK"
        } else {
            "400 Bad Request"
        };
        let _=write!(stream,"HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\nReturn to HsW Launcher. / Вернитесь в HsW Launcher.");
        if let Some(r) = result {
            return r;
        }
    }
    Err("authTimeout")
}
pub(super) fn interactive(client: &str, cancel: &AtomicBool) -> Result<String> {
    let random = native(1, &[])?;
    if random.len() != 64 {
        return Err("authStorage");
    }
    let verifier = B64.encode(&random[..32]);
    let state = B64.encode(&random[32..]);
    let challenge = B64.encode(Sha256::digest(verifier.as_bytes()));
    let socket = TcpListener::bind(("127.0.0.1", 0)).map_err(|_| "authBrowser")?;
    let redirect = format!(
        "http://localhost:{}/callback",
        socket.local_addr().map_err(|_| "authBrowser")?.port()
    );
    let params = form(&[
        ("client_id", client),
        ("redirect_uri", &redirect),
        ("response_type", "code"),
        ("response_mode", "query"),
        ("scope", SCOPE),
        ("prompt", "select_account"),
        ("state", &state),
        ("code_challenge", &challenge),
        ("code_challenge_method", "S256"),
    ]);
    check_cancel(cancel)?;
    native(2, format!("{MS}/authorize?{params}").as_bytes())?;
    let code = listen(
        socket,
        &state,
        Instant::now() + Duration::from_secs(180),
        cancel,
    )?;
    Ok(form(&[
        ("client_id", client),
        ("redirect_uri", &redirect),
        ("grant_type", "authorization_code"),
        ("code", &code),
        ("code_verifier", &verifier),
        ("scope", SCOPE),
    ]))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn binding_and_denial() {
        let req = |query: &str| {
            callback(
                format!("GET /callback?{query} HTTP/1.1\r\nHost: localhost:42\r\n\r\n").as_bytes(),
                "localhost:42",
                "current",
            )
        };
        assert!(req("state=old&code=a").is_none());
        assert!(req("state=current&state=current&code=a").is_none());
        assert_eq!(req("state=current&code=a%2Bb").unwrap().unwrap(), "a+b");
        assert_eq!(
            req("state=current&error=access_denied")
                .unwrap()
                .unwrap_err(),
            "authCancel"
        );
    }
    #[test]
    fn listener_closed() {
        for flag in [true, false] {
            let s = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = s.local_addr().unwrap();
            assert_eq!(
                listen(
                    s,
                    "",
                    Instant::now() + Duration::from_millis(20),
                    &AtomicBool::new(flag)
                )
                .unwrap_err(),
                if flag { "authCancel" } else { "authTimeout" }
            );
            assert!(TcpListener::bind(addr).is_ok());
        }
    }
}

#[cfg(test)]
#[test]
fn synthetic_loopback_rejects_unrelated_callback() {
    let socket = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = socket.local_addr().unwrap();
    let th = thread::spawn(move || {
        for state in ["wrong", "ok"] {
            let mut s = std::net::TcpStream::connect(addr).unwrap();
            write!(
                s,
                "GET /callback?state={state}&code=sample HTTP/1.1\r\nHost: localhost:{}\r\n\r\n",
                addr.port()
            )
            .unwrap();
            let mut response = String::new();
            s.read_to_string(&mut response).unwrap();
            assert!(response.starts_with(if state == "ok" {
                "HTTP/1.1 200"
            } else {
                "HTTP/1.1 400"
            }));
            assert!(!response.contains("sample"));
        }
    });
    assert_eq!(
        listen(
            socket,
            "ok",
            Instant::now() + Duration::from_secs(3),
            &AtomicBool::new(false)
        )
        .unwrap(),
        "sample"
    );
    th.join().unwrap();
}
