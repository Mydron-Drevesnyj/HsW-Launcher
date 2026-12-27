//! Synchronous GET transport. One easy handle owns the connection cache.
use curl::easy::{Easy, List};
use serde::de::DeserializeOwned;
use std::{
    cell::Cell,
    collections::HashSet,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration as D, Instant, SystemTime},
};
type Result<T> = std::result::Result<T, String>;
// All workers in a batch observe a server's Retry-After, including redirects.
#[derive(Clone, Default)]
pub(crate) struct Backoff(
    std::sync::Arc<std::sync::Mutex<std::collections::BTreeMap<String, Instant>>>,
);
impl Backoff {
    fn defer(&self, host: &str, d: D) {
        let until = Instant::now() + d.min(D::from_secs(61));
        let mut limits = self.0.lock().unwrap();
        let entry = limits.entry(host.to_owned()).or_insert(until);
        *entry = (*entry).max(until);
    }
    fn wait(&self, host: &str, cancel: &AtomicBool, end: Option<Instant>) -> Result<()> {
        loop {
            stop(cancel, end)?;
            let left = self
                .0
                .lock()
                .unwrap()
                .get(host)
                .map(|t| t.saturating_duration_since(Instant::now()))
                .unwrap_or_default();
            if left.is_zero() {
                return Ok(());
            }
            std::thread::sleep(left.min(D::from_millis(20)))
        }
    }
}
pub struct Client {
    pub(crate) throttle: Backoff,
    easy: Easy,
    pub connect: D,
    pub headers: D,
    pub idle: D,
    pub metadata: D,
}
impl Default for Client {
    fn default() -> Self {
        Self {
            easy: Easy::new(),
            throttle: Backoff::default(),
            connect: D::from_secs(10),
            headers: D::from_secs(15),
            idle: D::from_secs(30),
            metadata: D::from_secs(30),
        }
    }
}
fn transport(e: curl::Error) -> String {
    match e.code() {
        5 | 6 => "dns",
        7 => "connect",
        28 => "timeout",
        35 | 51 | 58 | 59 | 60 | 77 | 83 | 90 | 91 => "tls",
        16 | 18 | 52 | 55 | 56 | 92 => "interrupted",
        _ => "transport",
    }
    .into()
}
pub(crate) fn check(url: &str) -> Result<()> {
    #[cfg(test)]
    if let Some(local) = url.strip_prefix("http://127.0.0.1:") {
        if local.split('/').next().unwrap().parse::<u16>().is_ok() {
            return Ok(());
        }
    }
    let host = url
        .strip_prefix("https://")
        .and_then(|s| s.split(['/', '?', '#']).next())
        .ok_or("scheme")?;
    if host.is_empty()
        || host.contains(['@', '\\'])
        || url.chars().any(|c| c.is_control() || c == ' ')
    {
        return Err("scheme".into());
    }
    Ok(())
}
fn retry_after(s: &str) -> Option<D> {
    s.parse::<u64>().ok().map(D::from_secs).or_else(|| {
        httpdate::parse_http_date(s)
            .ok()
            .map(|t| t.duration_since(SystemTime::now()).unwrap_or_default())
    })
}
fn stop(cancel: &AtomicBool, deadline: Option<Instant>) -> Result<()> {
    if cancel.load(Ordering::Acquire) {
        Err("cancel".into())
    } else if deadline.is_some_and(|end| Instant::now() >= end) {
        Err("timeout".into())
    } else {
        Ok(())
    }
}
impl Client {
    pub fn bytes(
        &mut self,
        url: &str,
        headers: &[(&str, &str)],
        limit: usize,
        cancel: &AtomicBool,
    ) -> Result<Vec<u8>> {
        let mut data = vec![];
        self.get(
            url,
            headers,
            cancel,
            Some(Instant::now() + self.metadata),
            &mut |chunk| {
                if let Some(b) = chunk {
                    if b.len() > limit.saturating_sub(data.len()) {
                        return Err("metadataSize".into());
                    }
                    data.extend_from_slice(b)
                } else {
                    data.clear()
                }
                Ok(())
            },
        )?;
        Ok(data)
    }
    pub fn text(
        &mut self,
        url: &str,
        headers: &[(&str, &str)],
        cancel: &AtomicBool,
    ) -> Result<String> {
        String::from_utf8(self.bytes(url, headers, 8 * 1024 * 1024, cancel)?)
            .map_err(|_| "encoding".into())
    }
    pub fn json<T: DeserializeOwned>(
        &mut self,
        url: &str,
        headers: &[(&str, &str)],
        cancel: &AtomicBool,
    ) -> Result<T> {
        serde_json::from_slice(&self.bytes(url, headers, 8 * 1024 * 1024, cancel)?)
            .map_err(|_| "json".into())
    }
    // None resets the staging sink before a fresh attempt (never append to a partial file).
    pub(crate) fn get(
        &mut self,
        url: &str,
        headers: &[(&str, &str)],
        cancel: &AtomicBool,
        deadline: Option<Instant>,
        sink: &mut dyn FnMut(Option<&[u8]>) -> Result<()>,
    ) -> Result<()> {
        let mut attempt = 0;
        'retry: loop {
            stop(cancel, deadline)?;
            sink(None)?;
            let mut seen = HashSet::new();
            let mut current = url.to_owned();
            for hop in 0..=5 {
                check(&current)?;
                if !seen.insert(current.clone()) {
                    return Err("redirect".into());
                }
                stop(cancel, deadline)?;
                let host = current
                    .split_once("://")
                    .ok_or("scheme")?
                    .1
                    .split(['/', '?', '#', ':'])
                    .next()
                    .unwrap_or("")
                    .trim_end_matches('.')
                    .to_ascii_lowercase();
                self.throttle.wait(&host, cancel, deadline)?;
                let h = &mut self.easy;
                h.reset();
                h.url(&current).map_err(transport)?;
                h.useragent("HsW-Launcher/1.8.3").map_err(transport)?;
                h.connect_timeout(self.connect).map_err(transport)?;
                h.buffer_size(16 * 1024).map_err(transport)?;
                h.progress(true).map_err(transport)?;
                h.follow_location(false).map_err(transport)?;
                h.ssl_verify_peer(true).map_err(transport)?;
                h.ssl_verify_host(true).map_err(transport)?;
                #[cfg(test)]
                if current.starts_with("http://") {
                    h.proxy("").map_err(transport)?;
                }
                if let Some(end) = deadline {
                    h.timeout(
                        end.saturating_duration_since(Instant::now())
                            .max(D::from_millis(1)),
                    )
                    .map_err(transport)?;
                }
                // Never forward custom headers, including API keys, after a redirect.
                if hop == 0 {
                    let mut list = List::new();
                    for &(name, value) in headers {
                        if name.is_empty()
                            || !name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
                            || value.chars().any(char::is_control)
                            || matches!(
                                name.to_ascii_lowercase().as_str(),
                                "host"
                                    | "content-length"
                                    | "transfer-encoding"
                                    | "range"
                                    | "connection"
                                    | "proxy-authorization"
                            )
                        {
                            return Err("header".into());
                        }
                        list.append(&format!("{name}: {value}"))
                            .map_err(transport)?;
                    }
                    h.http_headers(list).map_err(transport)?;
                }
                let status = Cell::new(0u32);
                let start = Instant::now();
                let last = Cell::new(start);
                let ready = Cell::new(false);
                let mut ignored = 0usize;
                let mut delay = None;
                let mut failed = None;
                let mut aborted = None;
                let result = {
                    let mut t = h.transfer();
                    t.header_function(|line| {
                        if let Ok(line) = std::str::from_utf8(line) {
                            if line.starts_with("HTTP/") {
                                status.set(
                                    line.split_whitespace()
                                        .nth(1)
                                        .and_then(|n| n.parse().ok())
                                        .unwrap_or(0),
                                );
                                delay = None;
                                ready.set(false)
                            } else if line.trim().is_empty() && status.get() >= 200 {
                                if status.get() == 429 {
                                    self.throttle.defer(&host, delay.unwrap_or(D::from_secs(1)));
                                }
                                ready.set(true);
                                last.set(Instant::now())
                            } else if let Some((name, v)) = line.split_once(':') {
                                if name.eq_ignore_ascii_case("retry-after") {
                                    delay = retry_after(v.trim())
                                }
                            }
                        }
                        true
                    })
                    .map_err(transport)?;
                    t.write_function(|b| {
                        last.set(Instant::now());
                        if status.get() != 200 {
                            ignored += b.len();
                            if ignored > 65536 {
                                return Ok(0);
                            }
                            return Ok(b.len());
                        }
                        if let Err(e) = stop(cancel, deadline).and_then(|_| sink(Some(b))) {
                            failed = Some(e);
                            return Ok(0);
                        }
                        Ok(b.len())
                    })
                    .map_err(transport)?;
                    t.progress_function(|_, _, _, _| {
                        if let Err(e) = stop(cancel, deadline) {
                            aborted = Some(e);
                            return false;
                        }
                        let timed_out = if ready.get() {
                            last.get().elapsed() > self.idle
                        } else {
                            start.elapsed() > self.headers
                        };
                        if timed_out {
                            aborted = Some("timeout".into());
                            return false;
                        }
                        true
                    })
                    .map_err(transport)?;
                    t.perform()
                };
                stop(cancel, deadline)?;
                if let Some(e) = failed {
                    return Err(e);
                }
                let code = status.get();
                let error = if let Some(e) = aborted {
                    e
                } else if matches!(code, 301 | 302 | 303 | 307 | 308) {
                    current = h
                        .redirect_url()
                        .map_err(transport)?
                        .ok_or("redirect")?
                        .to_owned();
                    continue;
                } else if code >= 400 {
                    format!("http|{code}")
                } else if let Err(e) = result {
                    if e.is_couldnt_connect()
                        && matches!(h.os_errno().ok(), Some(50 | 51 | 100 | 101 | 10050 | 10051))
                    {
                        return Err("offline".into());
                    }
                    transport(e)
                } else if code == 200 {
                    return Ok(());
                } else {
                    return Err(format!("http|{code}"));
                };
                if attempt >= 2
                    || !matches!(
                        error.as_str(),
                        "timeout"
                            | "interrupted"
                            | "connect"
                            | "http|429"
                            | "http|500"
                            | "http|502"
                            | "http|503"
                            | "http|504"
                    )
                {
                    return Err(error);
                }
                attempt += 1;
                let wait = delay.unwrap_or(D::from_millis(150 * attempt));
                if wait > D::from_secs(60)
                    || deadline.is_some_and(|d| d.saturating_duration_since(Instant::now()) <= wait)
                {
                    return Err(error);
                }
                let pause = Instant::now();
                while pause.elapsed() < wait {
                    stop(cancel, deadline)?;
                    std::thread::sleep(D::from_millis(25).min(wait.saturating_sub(pause.elapsed())))
                }
                continue 'retry;
            }
            return Err("redirect".into());
        }
    }
}
#[cfg(test)]
#[test]
#[ignore = "explicit platform DNS and loopback TLS probe"]
fn platform_error_probe() {
    let mut c = Client::default();
    c.easy.proxy("").unwrap();
    let cancel = false.into();
    let err = c
        .text("https://hsw-probe.invalid/", &[], &cancel)
        .unwrap_err();
    println!("reserved .invalid: {err}");
    assert_eq!(err, "dns");
    let port = std::env::var("HSW_TLS_TEST_PORT")
        .unwrap()
        .parse::<u16>()
        .unwrap();
    let err = c
        .text(&format!("https://127.0.0.1:{port}/"), &[], &cancel)
        .unwrap_err();
    println!("untrusted loopback certificate: {err}");
    assert_eq!(err, "tls");
}

// A single exchange. Never redirect, retry or log a credential-bearing request.
impl Client {
    pub(crate) fn identity(
        &mut self,
        url: &str,
        headers: &[String],
        body: Option<&[u8]>,
        cancel: &AtomicBool,
    ) -> Result<(u32, serde_json::Value)> {
        stop(cancel, None)?;
        check(url)?;
        let h = &mut self.easy;
        h.reset();
        let mut bytes = Vec::new();
        let mut list = List::new();
        for header in headers {
            list.append(header).map_err(transport)?;
        }
        h.url(url).map_err(transport)?;
        h.useragent("HsW-Launcher/1.8.3").map_err(transport)?;
        h.http_headers(list).map_err(transport)?;
        h.connect_timeout(self.connect).map_err(transport)?;
        h.timeout(D::from_secs(30)).map_err(transport)?;
        h.progress(true).map_err(transport)?;
        if let Some(data) = body {
            h.post_fields_copy(data).map_err(transport)?;
        }
        let result = {
            let mut t = h.transfer();
            t.progress_function(|_, _, _, _| !cancel.load(Ordering::Acquire))
                .map_err(transport)?;
            t.write_function(|part| {
                if bytes.len() + part.len() > 1024 * 1024 {
                    return Ok(0);
                }
                bytes.extend_from_slice(part);
                Ok(part.len())
            })
            .map_err(transport)?;
            t.perform()
        };
        stop(cancel, None)?;
        result.map_err(transport)?;
        let code = h.response_code().map_err(transport)?;
        h.reset();
        Ok((code, serde_json::from_slice(&bytes).unwrap_or_default()))
    }
}

#[cfg(test)]
#[test]
fn identity_post_no_redirect_or_retry() {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/fixture", listener.local_addr().unwrap());
    let endpoint = url.clone();
    let worker = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut raw = Vec::new();
        stream.set_read_timeout(Some(D::from_secs(2))).unwrap();
        while !raw.ends_with(b"fixture=yes") && raw.len() < 4096 {
            let mut b = [0; 512];
            let n = stream.read(&mut b).unwrap();
            if n == 0 {
                break;
            }
            raw.extend_from_slice(&b[..n]);
        }
        assert!(raw.starts_with(b"POST /fixture "));
        assert!(raw.ends_with(b"fixture=yes"));
        write!(stream,"HTTP/1.1 307 Temporary Redirect\r\nLocation: {endpoint}\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}").unwrap();
    });
    let result = Client::default()
        .identity(&url, &[], Some(b"fixture=yes"), &AtomicBool::new(false))
        .unwrap();
    assert_eq!(result.0, 307);
    worker.join().unwrap();
}
