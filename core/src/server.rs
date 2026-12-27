//! Server status is independent from installation. No endpoint has been assigned.
use serde::{Deserialize, Serialize};
use std::{fs, io::Write, path::Path};
#[derive(Serialize, Deserialize)]
struct Capacity {
    hsw_server_capacity: u32,
}
#[derive(Serialize, Debug, PartialEq)]
pub struct Status {
    pub online: bool,
    pub players: u32,
    pub capacity: u32,
}
fn valid(n: u32) -> bool {
    (1..=i32::MAX as u32).contains(&n)
}
pub fn status(root: &Path, reply: Option<(i64, i64)>) -> Status {
    let path = root.join("server-capacity.json");
    let safe = !root.is_symlink() && !path.is_symlink();
    let saved = if safe && path.metadata().is_ok_and(|m| m.is_file() && m.len() < 128) {
        fs::read(&path)
            .ok()
            .and_then(|s| serde_json::from_slice::<Capacity>(&s).ok())
            .map(|c| c.hsw_server_capacity)
            .filter(|n| valid(*n))
    } else {
        None
    };
    let Some((players, capacity)) =
        reply.filter(|&(n, m)| n >= 0 && n <= m && m > 0 && m <= i32::MAX as i64)
    else {
        return Status {
            online: false,
            players: 0,
            capacity: saved.unwrap_or(100),
        };
    };
    let capacity = capacity as u32;
    if safe
        && saved != Some(capacity)
        && (saved.is_some() || !path.exists())
        && fs::create_dir_all(root).is_ok()
    {
        let tmp = root.join(format!(".hsw-server-{}.tmp", std::process::id()));
        if let Ok(mut f) = fs::File::create_new(&tmp) {
            let bytes = serde_json::to_vec(&Capacity {
                hsw_server_capacity: capacity,
            })
            .unwrap();
            if f.write_all(&bytes)
                .and_then(|_| f.sync_all())
                .and_then(|_| fs::rename(&tmp, path))
                .is_err()
            {
                let _ = fs::remove_file(tmp);
            }
        }
    }
    Status {
        online: true,
        players: players as u32,
        capacity,
    }
}
#[cfg(test)]
#[test]
fn persist_only_capacity() {
    let p = std::env::temp_dir().join(format!("hsw-capacity-{}", std::process::id()));
    assert!(!p.exists());
    assert_eq!(
        status(&p, None),
        Status {
            online: false,
            players: 0,
            capacity: 100
        }
    );
    assert!(!p.exists());
    for (n, m) in [(12, 64), (23, 150)] {
        assert_eq!(
            status(&p, Some((n, m))),
            Status {
                online: true,
                players: n as u32,
                capacity: m as u32
            }
        );
        for reply in [
            None,
            Some((-1, 100)),
            Some((1, 0)),
            Some((22, 21)),
            Some((0, i64::MAX)),
        ] {
            assert_eq!(
                status(&p, reply),
                Status {
                    online: false,
                    players: 0,
                    capacity: m as u32
                }
            );
        }
    }
    fs::remove_file(p.join("server-capacity.json")).unwrap();
    fs::remove_dir(p).unwrap();
}
