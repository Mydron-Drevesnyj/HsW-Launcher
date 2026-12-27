use super::tests::Temp;
use super::*;
use crate::http::Client;
use std::{
    io::{BufRead, BufReader},
    net::{TcpListener, TcpStream},
    sync::{atomic::AtomicUsize, Arc},
    thread,
    time::{Duration as D, Instant},
};

pub(super) struct Server {
    pub(super) url: String,
    count: Arc<AtomicUsize>,
    connections: Arc<AtomicUsize>,
    end: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<()>>,
}
fn serve(mut stream: TcpStream, count: &AtomicUsize, end: &AtomicBool) -> std::io::Result<()> {
    stream.set_nonblocking(false)?;
    stream.set_nodelay(true)?;
    stream.set_read_timeout(Some(D::from_millis(500)))?;
    let mut r = BufReader::new(stream.try_clone()?);
    while !end.load(Ordering::Acquire) {
        let mut request = String::new();
        if r.read_line(&mut request)? == 0 {
            break;
        }
        let path = request
            .split_whitespace()
            .nth(1)
            .unwrap()
            .trim_start_matches('/');
        let mut headers = String::new();
        loop {
            let mut line = String::new();
            if r.read_line(&mut line)? == 0 || line == "\r\n" {
                break;
            }
            headers += &line
        }
        let n = count.fetch_add(1, Ordering::Relaxed);
        assert!(headers.contains("HsW-Launcher/"));
        if path == "delayed" || path == "batchWait" {
            thread::sleep(D::from_millis(60))
        }
        let reply = match path {
            "redirect" => "302 Found\r\nLocation: json".into(),
            "loop" => "307 Redirect\r\nLocation: /loop".into(),
            "retry" if n == 0 => "503 Busy".into(),
            "drop" if n == 0 => "200 OK".into(),
            "limit" if n == 0 => "429 Busy\r\nRetry-After: 1".into(),
            "429" => "429 Busy\r\nRetry-After: 0".into(),
            "wait" | "batchWait" => "429 Busy\r\nRetry-After: 10".into(),
            "403" | "401" | "400" | "404" | "500" | "503" => format!("{path} Error"),
            _ if path.starts_with("hop") => format!("301 Moved\r\nLocation: /hop{}", n + 1),
            _ => "200 OK".into(),
        };
        if path == "stall" {
            for _ in 0..200 {
                if end.load(Ordering::Acquire) {
                    break;
                }
                thread::sleep(D::from_millis(20))
            }
            break;
        }
        if path == "json" {
            assert!(!headers.to_lowercase().contains("x-test:"))
        }
        let size = match path {
            "large" => 64 * 1024 * 1024,
            "slow" => 1024 * 1024,
            "json" => 2,
            _ => 1024,
        };
        if path == "unknown" {
            stream.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n")?;
            stream.write_all(&[7; 1024])?;
            break;
        }
        write!(stream, "HTTP/1.1 {reply}\r\nContent-Length: {size}\r\n\r\n")?;
        if path == "idle" {
            stream.write_all(&[7; 512])?;
            thread::sleep(D::from_millis(1250));
            break;
        }
        if path == "broken" || (path == "drop" && n == 0) {
            stream.write_all(&[7; 500])?;
            break;
        }
        if path == "json" {
            stream.write_all(b"{}")?;
            continue;
        }
        let buf = [if path == "bad" { 8 } else { 7 }; 16384];
        let mut left = size;
        while left > 0 {
            let k = left.min(buf.len());
            stream.write_all(&buf[..k])?;
            if path == "slow" {
                thread::sleep(D::from_millis(15))
            }
            left -= k;
        }
    }
    Ok(())
}
impl Server {
    pub(super) fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let count = Arc::new(AtomicUsize::new(0));
        let connections = Arc::new(AtomicUsize::new(0));
        let end = Arc::new(AtomicBool::new(false));
        let (a, b, c) = (count.clone(), connections.clone(), end.clone());
        let worker = thread::spawn(move || {
            thread::scope(|scope| {
                while !c.load(Ordering::Acquire) {
                    if let Ok((stream, _)) = listener.accept() {
                        b.fetch_add(1, Ordering::Relaxed);
                        let (a, c) = (a.clone(), c.clone());
                        scope.spawn(move || {
                            let _ = serve(stream, &a, &c);
                        });
                    } else {
                        thread::sleep(D::from_millis(1))
                    }
                }
            })
        });
        Self {
            url,
            count,
            connections,
            end,
            worker: Some(worker),
        }
    }
    fn requests(&self) -> usize {
        self.count.load(Ordering::Relaxed)
    }
    fn file(&self, id: usize, path: &str) -> Download {
        let n = match path {
            "large" => 65536,
            "slow" => 1024,
            _ => 1,
        };
        let mut h = Sha256::new();
        for _ in 0..n {
            h.update([7; 1024])
        }
        Download {
            component: "asset".into(),
            path: format!("minecraft/assets/item-{id}"),
            url: format!("{}/{path}", self.url),
            size: Some(n * 1024),
            sha256: Some(format!("{:x}", h.finalize())),
            sha1: None,
        }
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        self.end.store(true, Ordering::Release);
        self.worker.take().unwrap().join().unwrap()
    }
}
fn remote(files: Vec<Download>) -> Remote {
    Remote::new(FilePlan {
        target_versions: BTreeMap::from([("asset".into(), "1".into())]),
        files,
    })
    .unwrap()
}
fn execute(root: &Path, files: Vec<Download>, mode: &'static str) -> Result<Stats> {
    let source = remote(files);
    let cancel = AtomicBool::new(false);
    let mut values = vec![];
    let mut emit = |s: &str, p: i32| {
        if s == "download" {
            assert!((-1..=100).contains(&p));
            values.push(p);
            if mode == "cancel" && p >= 2 {
                cancel.store(true, Ordering::Release)
            }
        }
    };
    let mut j = Job::new(root, &source, &cancel, &mut emit);
    j.fault = mode;
    let result = j.run(false);
    let stats = j.stats;
    if result.is_err() {
        assert!(!values.contains(&100) || mode == "crash" || mode == "committed")
    }
    if mode == "unknown" {
        assert_eq!(values, [-1])
    }
    if mode == "drop" {
        assert_eq!(values, [0, 48, 99, 100]);
        assert_eq!(stats.copied, 1024)
    }
    result.map(|_| stats)
}
#[test]
fn metadata_and_redirects() {
    let s = Server::start();
    let c = &mut Client::default();
    let flag = AtomicBool::new(false);
    let url = |p: &str| format!("{}/{p}", s.url);
    assert_eq!(c.text(&url("json"), &[], &flag).unwrap(), "{}");
    assert!(c
        .json::<serde_json::Value>(&url("redirect"), &[("X-Test", "discard")], &flag)
        .is_ok());
    assert_eq!(
        c.json::<serde_json::Value>(&url("file"), &[], &flag)
            .unwrap_err(),
        "json"
    );
    assert_eq!(
        c.bytes(&url("file"), &[], 16, &flag).unwrap_err(),
        "metadataSize"
    );
    for name in ["loop", "hop0"] {
        assert_eq!(
            c.bytes(&url(name), &[], 2048, &flag).unwrap_err(),
            "redirect"
        )
    }
    assert_eq!(
        c.bytes("http://example.org", &[], 12, &flag).unwrap_err(),
        "scheme"
    );
    assert_eq!(
        c.bytes(&url("file"), &[("X-Test", "foo\r\nbad")], 12, &flag)
            .unwrap_err(),
        "header"
    );
}
#[test]
fn status_retry_policy() {
    for (path, attempts) in [
        ("400", 1),
        ("401", 1),
        ("403", 1),
        ("404", 1),
        ("500", 3),
        ("503", 3),
        ("broken", 3),
        ("limit", 2),
        ("retry", 2),
    ] {
        let s = Server::start();
        let start = Instant::now();
        let r = Client::default().bytes(
            &format!("{}/{path}", s.url),
            &[],
            2048,
            &AtomicBool::new(false),
        );
        assert_eq!(s.requests(), attempts, "{path}");
        if path == "limit" {
            assert!(start.elapsed() >= D::from_secs(1))
        }
        match path {
            "retry" | "limit" => assert_eq!(r.unwrap().len(), 1024),
            "broken" => assert_eq!(r.unwrap_err(), "interrupted"),
            _ => assert_eq!(r.unwrap_err(), format!("http|{path}")),
        }
    }
}
#[test]
fn cancellation_latency() {
    for path in ["stall", "wait", "slow"] {
        let s = Server::start();
        let cancel = AtomicBool::new(false);
        thread::scope(|scope| {
            let t = scope.spawn(|| {
                while s.requests() == 0 {
                    thread::sleep(D::from_millis(1))
                }
                thread::sleep(D::from_millis(80));
                let now = Instant::now();
                cancel.store(true, Ordering::Release);
                now
            });
            assert_eq!(
                Client::default()
                    .bytes(&format!("{}/{path}", s.url), &[], 2097152, &cancel)
                    .unwrap_err(),
                "cancel"
            );
            let latency = t.join().unwrap().elapsed();
            println!("cancel {path} {latency:?}");
            assert!(latency < D::from_secs(2))
        })
    }
    let s = Server::start();
    let mut c = Client::default();
    c.metadata = D::from_millis(280);
    assert_eq!(
        c.bytes(
            &format!("{}/stall", s.url),
            &[],
            16,
            &AtomicBool::new(false)
        )
        .unwrap_err(),
        "timeout"
    );
}
#[test]
fn hashes_and_retries() {
    let t = Temp::new();
    let s = Server::start();
    execute(&t.0, vec![s.file(0, "drop")], "drop").unwrap();
    let record = fs::read(t.0.join(RECORD)).unwrap();
    for (p, expected) in [
        ("bad", "checksum"),
        ("broken", "interrupted"),
        ("403", "http|403"),
        ("size", "size"),
    ] {
        let mut f = s.file(1, p);
        if p == "size" {
            f.size = Some(1025)
        }
        assert_eq!(execute(&t.0, vec![f], "").unwrap_err(), expected);
        assert_eq!(fs::read(t.0.join(RECORD)).unwrap(), record);
        assert_eq!(
            fs::read(t.0.join("minecraft/assets/item-0")).unwrap(),
            vec![7; 1024]
        );
    }
    let mut f = s.file(1, "unknown");
    f.size = None;
    f.sha256 = None;
    f.sha1 = Some(format!("{:x}", sha1::Sha1::digest([7; 1024])));
    execute(&t.0, vec![f], "unknown").unwrap();
    let m: Manifest = read_json(&t.0.join(RECORD)).unwrap();
    assert_eq!(m.files[0].algorithm, "sha256");
    assert_eq!(m.files[0].size, 1024);
    let mut f = s.file(2, "file");
    f.sha1 = Some("0".repeat(40));
    execute(&t.0, vec![f], "").unwrap();
}
#[test]
fn offline_rollback_and_resume() {
    let t = Temp::new();
    let s = Server::start();
    let make = || vec![s.file(0, "ok"), s.file(1, "slow"), s.file(2, "ok")];
    assert_eq!(execute(&t.0, make(), "cancel").unwrap_err(), "cancel");
    assert_eq!(execute(&t.0, make(), "").unwrap().reused, 1);
    let prior = fs::read(t.0.join(RECORD)).unwrap();
    let next = || (3..6).map(|i| s.file(i, "ok")).collect();
    assert_eq!(execute(&t.0, next(), "crash").unwrap_err(), "crash");
    drop(s);
    t.run(false, "startup").unwrap();
    t.run(false, "startup").unwrap();
    assert_eq!(fs::read(t.0.join(RECORD)).unwrap(), prior);
    for i in 0..3 {
        assert!(!t
            .0
            .join(format!("minecraft/assets/item-{}", i + 3))
            .exists())
    }
    let s = Server::start();
    assert_eq!(
        execute(&t.0, (3..6).map(|i| s.file(i, "ok")).collect(), "")
            .unwrap()
            .reused,
        3
    );
    assert_eq!(s.requests(), 0);
}
#[test]
fn measurements() {
    for (n, path) in [(1, "small"), (1, "large"), (1000, "small")] {
        let t = Temp::new();
        let s = Server::start();
        let files = (0..n).map(|i| s.file(i, path)).collect();
        let start = Instant::now();
        let stats = execute(&t.0, files, "").unwrap();
        let elapsed = start.elapsed();
        assert_eq!(s.requests(), n);
        let connections = s.connections.load(Ordering::Relaxed);
        println!(
            "files={n} bytes={} elapsed={elapsed:?} connections={connections} reused={}",
            stats.copied,
            n - connections
        );
        assert_eq!(connections, 1);
    }
}

#[test]
fn child_exit_without_server() {
    if let Ok(dir) = std::env::var("HSW_NETWORK_CHILD") {
        let file: FilePlan =
            serde_json::from_str(&std::env::var("HSW_LOOPBACK_PLAN").unwrap()).unwrap();
        let src = Remote::new(file).unwrap();
        Job::new(
            Path::new(&dir),
            &src,
            &AtomicBool::new(false),
            &mut |s, p| {
                if s == "install" && p > 0 {
                    std::process::exit(74)
                }
            },
        )
        .run(false)
        .unwrap();
        panic!("no interruption")
    }
    let t = Temp::new();
    let s = Server::start();
    execute(&t.0, vec![s.file(0, "file")], "").unwrap();
    let old = fs::read(t.0.join(RECORD)).unwrap();
    let plan = serde_json::json!({"target_versions":{"asset":"2"},"files":[{"component":"asset","url":format!("{}/file",s.url),"path":"minecraft/assets/other","sha256":s.file(1,"file").sha256}]});
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "install::network_tests::child_exit_without_server",
        ])
        .env("HSW_NETWORK_CHILD", &t.0)
        .env("HSW_LOOPBACK_PLAN", plan.to_string())
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(74));
    drop(s);
    t.run(false, "startup").unwrap();
    assert_eq!(fs::read(t.0.join(RECORD)).unwrap(), old);
    assert!(!t.0.join("minecraft/assets/other").exists());
    assert_eq!(
        fs::read(t.0.join("minecraft/assets/item-0")).unwrap(),
        vec![7; 1024]
    );
}
#[test]
fn dynamic_noop_and_repair() {
    let s = Server::start();
    let t = Temp::new();
    let make = || {
        let mut f = s.file(0, "file");
        f.size = None;
        f.sha256 = None;
        f.sha1 = Some(format!("{:x}", sha1::Sha1::digest([7; 1024])));
        vec![f]
    };
    execute(&t.0, make(), "unknown").unwrap();
    assert_eq!(execute(&t.0, make(), "").unwrap().kept, 1);
    assert_eq!(s.requests(), 1);
    fs::write(t.0.join("minecraft/assets/item-0"), [8; 1024]).unwrap();
    assert_eq!(execute(&t.0, make(), "unknown").unwrap().copied, 1024);
    assert_eq!(s.requests(), 2);
    let mut bad = s.file(1, "file");
    bad.sha256 = None;
    assert!(Remote::new(FilePlan {
        target_versions: BTreeMap::from([("asset".into(), "1".into())]),
        files: vec![bad]
    })
    .is_err());
    let mut f = s.file(1, "file");
    f.path = "minecraft/saves/user".into();
    assert!(Remote::new(FilePlan {
        target_versions: BTreeMap::from([("asset".into(), "1".into())]),
        files: vec![f]
    })
    .is_err());
}
#[test]
fn idle_timeout() {
    let s = Server::start();
    let mut client = Client::default();
    client.idle = D::from_millis(80);
    client.metadata = D::from_secs(2);
    assert_eq!(
        client
            .bytes(
                &format!("{}/idle", s.url),
                &[],
                4096,
                &AtomicBool::new(false)
            )
            .unwrap_err(),
        "timeout"
    );
}

fn assets(server: &Server, n: usize, kind: &str) -> Remote {
    let mut list = vec![];
    for i in 0..n {
        let mut entry = server.file(i, kind);
        entry.path = format!("minecraft/assets/objects/{i}");
        list.push(entry);
    }
    let mut src = remote(list);
    src.real = true;
    src
}

#[test]
fn parallel_install_recheck_repair_and_failure() {
    let t = Temp::new();
    let server = Server::start();
    let cancel = AtomicBool::new(false);
    let mut cb = |_: &str, _| {};
    let src = assets(&server, 32, "delayed");
    let mut job = Job::new(&t.0, &src, &cancel, &mut cb);
    job.run(false).unwrap();
    assert_eq!(server.requests(), 32);
    assert_eq!(server.connections.load(Ordering::Relaxed), batch::LIMIT);
    let record = fs::read(t.0.join(RECORD)).unwrap();
    let mut job = Job::new(&t.0, &src, &cancel, &mut cb);
    job.run(false).unwrap();
    assert_eq!(job.stats.kept, 32);
    assert_eq!(server.requests(), 32);
    for n in [1, 5] {
        for i in 0..n {
            fs::write(t.0.join(format!("minecraft/assets/objects/{i}")), [3; 1024]).unwrap();
        }
        let mut job = Job::new(&t.0, &src, &cancel, &mut cb);
        job.run(false).unwrap();
        assert_eq!(job.stats.downloaded, n);
        assert_eq!(fs::read(t.0.join(RECORD)).unwrap(), record);
    }
    let mut files: Vec<_> = (32..64)
        .map(|i| server.file(i, if i == 41 { "bad" } else { "delayed" }))
        .collect();
    for e in &mut files {
        e.path = e.path.replace("assets/item-", "assets/objects/");
    }
    let mut bad = remote(files);
    bad.real = true;
    assert_eq!(
        Job::new(&t.0, &bad, &cancel, &mut cb)
            .run(false)
            .unwrap_err(),
        "checksum"
    );
    assert_eq!(fs::read(t.0.join(RECORD)).unwrap(), record);
    let retry = assets(&server, 64, "delayed");
    let mut job = Job::new(&t.0, &retry, &cancel, &mut cb);
    job.run(false).unwrap();
    assert!(job.stats.reused >= 1);
    assert_eq!(job.stats.reused + job.stats.downloaded, 32);
    assert!(!t.0.join(TEMP).exists());
}

#[test]
fn parallel_cancel_and_join() {
    for kind in ["slow", "stall", "batchWait"] {
        let t = Temp::new();
        let s = Server::start();
        let src = assets(&s, 24, kind);
        let stop = AtomicBool::new(false);
        let mut emit = |_: &str, _| {};
        thread::scope(|scope| {
            let timer = scope.spawn(|| {
                let start = Instant::now();
                while s.requests() < batch::LIMIT && start.elapsed() < D::from_secs(4) {
                    thread::sleep(D::from_millis(1));
                }
                thread::sleep(D::from_millis(80));
                stop.store(true, Ordering::Release);
                Instant::now()
            });
            let result = Job::new(&t.0, &src, &stop, &mut emit).run(false);
            let elapsed = timer.join().unwrap().elapsed();
            println!("{kind}: cancel {elapsed:?}, requests {}", s.requests());
            assert_eq!(result.unwrap_err(), "cancel");
            assert_eq!(s.requests(), batch::LIMIT);
            assert!(elapsed < D::from_secs(3));
        });
        assert!(!t.0.join(RECORD).exists());
        assert!(!fs::read_dir(t.0.join(TEMP)).unwrap().any(|x| x
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with("file-")));
    }
}

#[test]
fn sibling_observes_retry_after() {
    let s = Server::start();
    let mut a = Client::default();
    let mut b = Client::default();
    b.throttle = a.throttle.clone();
    let flag = AtomicBool::new(false);
    thread::scope(|scope| {
        let t = scope.spawn(|| {
            a.bytes(&format!("{}/limit", s.url), &[], 2048, &flag)
                .unwrap()
        });
        while s.requests() == 0 {
            thread::sleep(D::from_millis(1))
        }
        thread::sleep(D::from_millis(100));
        let start = Instant::now();
        b.bytes(&format!("{}/ok", s.url), &[], 2048, &flag).unwrap();
        assert!(start.elapsed() >= D::from_millis(800));
        t.join().unwrap();
    });
}

#[test]
fn parallel_retry_progress_and_crash() {
    let t = Temp::new();
    let s = Server::start();
    let src = assets(&s, 16, "drop");
    let stop = AtomicBool::new(false);
    let mut percents = vec![];
    let mut cb = |stage: &str, p| {
        if stage == "assets" {
            percents.push(p)
        }
    };
    let mut j = Job::new(&t.0, &src, &stop, &mut cb);
    j.fault = "crash";
    assert_eq!(j.run(false).unwrap_err(), "crash");
    assert_eq!(s.requests(), 17);
    assert_eq!(j.stats.download_bytes, 16384);
    assert_eq!(percents.last(), Some(&100));
    assert!(percents[..percents.len() - 1]
        .iter()
        .all(|p| (0..100).contains(p)));
    drop(s);
    t.run(false, "startup").unwrap();
    assert!(!t.0.join(RECORD).exists());
    let mut cb = |_: &str, _| {};
    let mut job = Job::new(&t.0, &src, &stop, &mut cb);
    job.run(false).unwrap();
    assert_eq!(job.stats.reused, 16);
}
