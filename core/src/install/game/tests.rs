use super::*;
use crate::install::tests::Temp;

#[test]
fn platform_and_features() {
    let rules = json!({"rules":[{"action":"allow","os":{"name":"osx","arch":"arm64"}},{"action":"disallow","features":{"is_demo_user":true}}]});
    assert!(allowed(&rules, "osx", "aarch64").unwrap());
    assert!(!allowed(&rules, "osx", "x86_64").unwrap());
    assert!(!allowed(&rules, "windows", "aarch64").unwrap());
    assert!(allowed(&json!({"rules":[{"action":"unknown"}]}), "linux", "x86_64").is_err());
}
#[test]
fn expansion_preserves_argument_boundaries() {
    let vars = BTreeMap::from([
        ("dir", "Пример пути/${name}".into()),
        ("name", "Stage".into()),
    ]);
    assert_eq!(
        arguments(
            &json!(["--gameDir","${dir}",{"value":["-Dkey=${name}",""]}]),
            &vars
        )
        .unwrap(),
        ["--gameDir", "Пример пути/${name}", "-Dkey=Stage", ""]
    );
    assert!(expand("${missing}", &vars).is_err());
}
#[test]
fn ordered_unique_classpath_and_missing_client() {
    let mut m = Local::new(false).target().clone();
    let loader = "minecraft/libraries/net/fabricmc/fabric-loader/v/f.jar";
    let client = "minecraft/versions/x/x.jar";
    let env = json!({"minecraft":"x","classpath":[loader,loader,client]});
    for path in [loader, client] {
        assert!(classpath(&m, &env).is_err());
        m.files.push(Entry {
            path: path.into(),
            size: 0,
            algorithm: "sha256".into(),
            checksum: "".into(),
        });
    }
    let paths = classpath(&m, &env).unwrap();
    assert_eq!(
        std::env::split_paths(&paths).collect::<Vec<_>>(),
        [PathBuf::from(&loader[10..]), PathBuf::from(&client[10..])]
    );
    assert!(classpath(
        &m,
        &json!({"minecraft":"x","classpath":[loader,client,"minecraft/mods/foo.jar"]})
    )
    .is_err());
}
#[test]
fn only_mod_changes_invalidate_play() {
    let t = Temp::new();
    let src = Local::new(false);
    let stop = AtomicBool::new(false);
    let mut cb = |_: &str, _: i32| {};
    let mut job = Job::new(&t.0, &src, &stop, &mut cb);
    fs::create_dir_all(t.0.join("minecraft/mods")).unwrap();
    let mut prev = String::new();
    for value in [
        json!({}),
        json!({}),
        json!({"dark_theme":true,"language":"en","auto_launch":true}),
        json!({"jvm_arguments":"-ea"}),
        json!({"java_mode":"manual","java_path":"/test/bin/java"}),
        json!({}),
        json!({}),
        json!({"memory_mb":2048}),
    ] {
        fs::write(t.0.join("settings.json"), value.to_string()).unwrap();
        let stamp = fingerprint(&mut job, src.target()).unwrap();
        if !prev.is_empty() {
            assert_eq!(stamp, prev);
        }
        prev = stamp;
    }
    fs::write(t.0.join("minecraft/mods/test.jar.disabled"), b"test").unwrap();
    assert_ne!(prev, fingerprint(&mut job, src.target()).unwrap());
}
#[test]
fn redact_and_decode_partial_lines() {
    let (s, truncated) = session::drain(
        &b"password=value\nx-api-key: test\nBearer xxx\naccessTOKEN=xxx\n\xffunclosed"[..],
    );
    assert!(!truncated);
    assert_eq!(s, "[…]\n[…]\n[…]\n[…]\n�unclosed");
}
#[test]
fn rotate_owned_logs_only() {
    let t = Temp::new();
    let dir = t.0.join("logs");
    fs::create_dir(&dir).unwrap();
    let user = dir.join("hsw-00000000000000000000.log");
    fs::write(&user, "user").unwrap();
    fs::create_dir_all(t.0.join("minecraft/logs")).unwrap();
    let latest = t.0.join("minecraft/logs/latest.log");
    fs::write(&latest, "other").unwrap();
    session::create(&dir).unwrap();
    let oldest = fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .find(|f| f.path() != user)
        .unwrap()
        .path();
    for _ in 0..20 {
        session::create(&dir).unwrap();
    }
    assert_eq!(fs::read_dir(dir).unwrap().count(), 21);
    assert!(!oldest.exists());
    assert_eq!(fs::read_to_string(user).unwrap(), "user");
    assert_eq!(fs::read_to_string(latest).unwrap(), "other");
}
#[cfg(unix)]
#[test]
fn real_children_cancel_exit_signal_and_large_output() {
    let t = Temp::new();
    let run = |script: &str, cancel: bool| {
        let mut cmd = Command::new("/bin/sh");
        cmd.current_dir(&t.0).args(["-c", script]);
        let mut started = false;
        let result = execute(cmd, &AtomicBool::new(cancel), &mut |s, _| {
            started = s == "playing"
        });
        assert_eq!(started, !cancel);
        result
    };
    assert_eq!(run("exit 0", true).unwrap_err(), "cancel");
    assert_eq!(run("exit 0", false).unwrap(), "returned");
    assert_eq!(run("i=0; while [ $i -lt 15000 ]; do echo 1234567890; echo 1234567890 >&2; i=$((i+1)); done; echo Мир; printf final >&2; exit 7",false).unwrap(),"gameCrash");
    let report = || serde_json::from_str::<Value>(&REPORT.lock().unwrap()).unwrap();
    let r = report();
    assert_eq!(r["code"], 7);
    assert_eq!(r["truncated"], true);
    assert!(r["output"].as_str().unwrap().ends_with("Мир\nfinal"));
    assert!(!t.0.join("latest.log").exists());
    assert_eq!(run("kill -TERM $$", false).unwrap(), "gameCrash");
    assert_eq!(report()["kind"], "signal");
    assert_eq!(report()["code"], 15);
}

#[test]
fn java_must_match_game_and_mods() {
    let env = json!({"java_major":25});
    let rule = json!({"constraints":[{"depends":{"java":[">=25.0.2"]}}]});
    assert!(compatible(&env, &rule, "25.0.5"));
    assert!(!compatible(&env, &rule, "25.0.1"));
    assert!(!compatible(&env, &rule, "26"));
}

#[test]
fn identity_lines_are_filtered() {
    let (log, _) = session::drain(
        "code=private\nXBL3.0 x=private\nRpsTicket private\nrefresh_token private\nOK".as_bytes(),
    );
    assert!(!log.contains("private"));
    assert!(log.contains("OK"));
}

#[test]
fn no_game_without_service_binding() {
    let t = Temp::new();
    fs::write(
        t.0.join("settings.json"),
        br#"{"auto_launch":true,"license_selected":true,"profile":{"ready":true}}"#,
    )
    .unwrap();
    for play in [false, true] {
        assert!(run(&t.0, play, &mut |_, _| panic!(
            "must fail before preparation"
        ))
        .is_err());
    }
    assert!(auth::credentials(true).is_err());
}

#[test]
fn require_official_game_arguments() {
    let vars = BTreeMap::from([
        ("auth_player_name", "A".into()),
        ("auth_uuid", "B".into()),
        ("auth_access_token", "C".into()),
        ("clientid", "D".into()),
        ("auth_xuid", "E".into()),
    ]);
    let args = "--username A --uuid B --accessToken C --clientId D --xuid E"
        .split_whitespace()
        .map(str::to_owned)
        .collect::<Vec<_>>();
    check_identity_args(&args, &vars).unwrap();
    for change in ["--demo", "--uuid=B", "--session", "--username"] {
        let mut bad = args.clone();
        bad.push(change.into());
        assert!(check_identity_args(&bad, &vars).is_err());
    }
    assert!(check_identity_args(&args[2..], &vars).is_err());
    let mut bad = args;
    bad[5] = "".into();
    assert!(check_identity_args(&bad, &vars).is_err());
}
