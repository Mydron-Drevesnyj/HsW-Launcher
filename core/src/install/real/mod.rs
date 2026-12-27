//! Single transaction for the environment and verified Fabric mods.
mod components;
use super::*;
use crate::http::Client;
use serde_json::{json, Value};
use std::time::Instant;
mod runtime;
pub(super) use runtime::Tree;

fn text<'a>(v: &'a Value, k: &str) -> Result<&'a str> {
    v[k].as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "metadata".into())
}
fn list<'a>(v: &'a Value, k: &str) -> Result<&'a Vec<Value>> {
    v[k].as_array()
        .filter(|a| !a.is_empty())
        .ok_or_else(|| "metadata".into())
}
fn safe(s: &str) -> Result<&str> {
    if s.is_empty()
        || s == "."
        || s == ".."
        || !s
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-._+".contains(&c))
    {
        return Err("metadata".into());
    }
    Ok(s)
}
fn official(url: &str, host: &str) -> Result<()> {
    if !url.starts_with(&format!("https://{host}/")) {
        return Err("scheme".into());
    }
    Ok(())
}
fn digest(s: &str, n: usize) -> Result<&str> {
    if s.len() != n || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("metadata".into());
    }
    Ok(s)
}
struct Context<'a> {
    client: Client,
    cancel: &'a AtomicBool,
    emit: &'a mut dyn FnMut(&str, i32),
    phase: &'static str,
    requests: u64,
    bytes: u64,
}
impl Context<'_> {
    fn step(&mut self, phase: &'static str) {
        self.phase = phase;
        (self.emit)(phase, -1)
    }
    fn fetch(&mut self, url: &str) -> Result<Vec<u8>> {
        self.requests += 1;
        let data = self.client.bytes(url, &[], 8 * 1024 * 1024, self.cancel)?;
        self.bytes += data.len() as u64;
        Ok(data)
    }
    fn json(&mut self, url: &str) -> Result<Value> {
        decode(&self.fetch(url)?)
    }
    fn verified(&mut self, row: &Value) -> Result<(Vec<u8>, Value)> {
        let url = text(row, "url")?;
        official(url, "piston-meta.mojang.com")?;
        let bytes = self.fetch(url)?;
        if row["size"]
            .as_u64()
            .is_some_and(|n| n != bytes.len() as u64)
            || format!("{:x}", sha1::Sha1::digest(&bytes)) != text(row, "sha1")?
        {
            return Err("checksum".into());
        }
        let value = decode(&bytes)?;
        Ok((bytes, value))
    }
}
fn decode(b: &[u8]) -> Result<Value> {
    serde_json::from_slice(b).map_err(|_| "json".into())
}
#[derive(Default)]
struct Bundle {
    requirements: Value,
    versions: BTreeMap<String, String>,
    files: BTreeMap<String, Download>,
    inline: BTreeMap<String, Vec<u8>>,
    classpath: BTreeMap<String, String>,
}
impl Bundle {
    fn add(
        &mut self,
        component: &str,
        path: String,
        url: String,
        size: Option<u64>,
        sha1: Option<String>,
        sha256: Option<String>,
    ) -> Result<()> {
        if let Some(old) = self.files.get(&path) {
            if old.sha1 == sha1 && old.sha256 == sha256 && old.size == size {
                return Ok(());
            }
            return Err("dependency".into());
        }
        self.files.insert(
            path.clone(),
            Download {
                component: component.into(),
                path,
                url,
                size,
                sha1,
                sha256,
            },
        );
        Ok(())
    }
    fn data(&mut self, component: &str, path: String, b: Vec<u8>) -> Result<()> {
        self.add(
            component,
            path.clone(),
            "https://piston-meta.mojang.com/".into(),
            Some(b.len() as u64),
            None,
            Some(format!("{:x}", Sha256::digest(&b))),
        )?;
        self.inline.insert(path, b);
        Ok(())
    }
    fn mojang(&mut self, path: String, file: &Value, host: &str) -> Result<()> {
        let url = text(file, "url")?;
        official(url, host)?;
        self.add(
            "minecraft",
            path,
            url.into(),
            Some(file["size"].as_u64().ok_or("metadata")?),
            Some(digest(text(file, "sha1")?, 40)?.into()),
            None,
        )
    }
    fn library(&mut self, name: &str, path: &str) -> Result<()> {
        let fields = name.split(':').collect::<Vec<_>>();
        if !(3..=4).contains(&fields.len()) {
            return Err("metadata".into());
        }
        let key = format!(
            "{}:{}:{}",
            fields[0],
            fields[1],
            fields.get(3).unwrap_or(&"")
        );
        if self
            .classpath
            .insert(key, path.into())
            .is_some_and(|old| old != path)
        {
            return Err("dependency".into());
        }
        Ok(())
    }
}
fn applies(lib: &Value) -> Result<bool> {
    let name = text(lib, "name")?;
    let mut allow = lib.get("rules").is_none();
    if !allow {
        for rule in list(lib, "rules")? {
            let os = &rule["os"];
            if rule.get("features").is_some() || os.get("version").is_some() {
                return Err("rules".into());
            }
            if os["name"].as_str().is_some_and(|s| s != "osx")
                || os["arch"]
                    .as_str()
                    .is_some_and(|s| !matches!(s, "arm64" | "aarch64"))
            {
                continue;
            }
            allow = match text(rule, "action")? {
                "allow" => true,
                "disallow" => false,
                _ => return Err("rules".into()),
            };
        }
    }
    if lib.get("natives").is_some() {
        return Err("rules".into());
    }
    Ok(allow && !name.ends_with(":natives-macos") && !name.ends_with(":osx-x86_64"))
}
fn maven(name: &str) -> Result<String> {
    let parts = name.split(':').map(safe).collect::<Result<Vec<_>>>()?;
    let [g, a, v] = parts.as_slice() else {
        return Err("metadata".into());
    };
    Ok(format!("{}/{a}/{v}/{a}-{v}.jar", g.replace('.', "/")))
}
fn assets(bundle: &mut Bundle, index: &Value, total: u64) -> Result<()> {
    let objects = index["objects"]
        .as_object()
        .filter(|m| !m.is_empty())
        .ok_or("metadata")?;
    let mut sum = 0u64;
    for asset in objects.values() {
        let hash = digest(text(asset, "hash")?, 40)?;
        let size = asset["size"].as_u64().ok_or("metadata")?;
        sum = sum.checked_add(size).ok_or("size")?;
        let key = format!("{}/{hash}", &hash[..2]);
        bundle.add(
            "minecraft",
            format!("minecraft/assets/objects/{key}"),
            format!("https://resources.download.minecraft.net/{key}"),
            Some(size),
            Some(hash.into()),
            None,
        )?;
    }
    if sum != total {
        return Err("metadata".into());
    }
    Ok(())
}
fn check_profile(profile: &Value, meta: &Value, loader: &str) -> Result<()> {
    use std::collections::BTreeSet;
    if text(profile, "mainClass")? != text(&meta["mainClass"], "client")? {
        return Err("dependency".into());
    }
    let loader_name = format!("net.fabricmc:fabric-loader:{loader}");
    let mut expected = BTreeSet::from([loader_name.as_str()]);
    for key in ["common", "client"] {
        let rows = meta["libraries"][key].as_array().ok_or("metadata")?;
        for row in rows {
            expected.insert(text(row, "name")?);
        }
    }
    let got = list(profile, "libraries")?
        .iter()
        .map(|l| text(l, "name"))
        .collect::<Result<BTreeSet<_>>>()?;
    if expected != got || got.len() < 2 {
        return Err("dependency".into());
    }
    Ok(())
}
// Only metadata committed in the current installation can substitute a response.
struct Installed<'a> {
    root: &'a Path,
    manifest: Option<&'a Manifest>,
}
impl Installed<'_> {
    fn version(&self, key: &str) -> Option<&str> {
        self.manifest?.components.get(key).map(String::as_str)
    }
    fn data(&self, rel: &str) -> Result<Option<(Vec<u8>, Value)>> {
        let Some(e) = self.manifest.and_then(|m| m.get(rel)) else {
            return Ok(None);
        };
        let source = Local::new(false);
        let stop = AtomicBool::new(false);
        let mut cb = |_: &str, _: i32| {};
        let path = Job::new(self.root, &source, &stop, &mut cb).path(rel)?;
        if e.size > 8 * 1024 * 1024
            || !metadata(&path)?.is_some_and(|m| m.is_file() && m.len() == e.size)
        {
            return Ok(None);
        }
        let raw = fs::read(path).map_err(io)?;
        if format!("{:x}", Sha256::digest(&raw)) != e.checksum {
            return Ok(None);
        }
        Ok(decode(&raw).ok().map(|v| (raw, v)))
    }
}
fn environment(
    installed: &Installed,
    pin_loader: bool,
    c: &mut Context,
    manual: Option<&str>,
    release: &Value,
    manifest: &Value,
    games: &Value,
) -> Result<(Bundle, Option<Value>)> {
    c.step("mojang");

    let game = safe(text(&release["depends"], "minecraft")?)?;

    let dir = format!("minecraft/versions/{game}");
    let (raw, detail) = match installed.data(&format!("{dir}/{game}.json"))? {
        Some(pair) => pair,
        None => {
            let fetched;
            let manifest = if manifest.is_null() {
                fetched =
                    c.json("https://piston-meta.mojang.com/mc/game/version_manifest_v2.json")?;
                &fetched
            } else {
                manifest
            };
            let row = list(manifest, "versions")?
                .iter()
                .find(|m| m["id"] == game && m["type"] == "release")
                .ok_or("dependency")?;
            c.verified(row)?
        }
    };
    if detail["id"] != game || detail["type"] != "release" {
        return Err("dependency".into());
    }
    let major = detail["javaVersion"]["majorVersion"]
        .as_u64()
        .ok_or("metadata")?;
    let mut b = Bundle::default();
    b.versions.insert("minecraft".into(), game.into());

    b.data("minecraft", format!("{dir}/{game}.json"), raw)?;
    let client = format!("{dir}/{game}.jar");
    b.mojang(
        client.clone(),
        &detail["downloads"]["client"],
        "piston-data.mojang.com",
    )?;
    let log = &detail["logging"]["client"]["file"];
    b.mojang(
        format!("minecraft/assets/log_configs/{}", safe(text(log, "id")?)?),
        log,
        "piston-data.mojang.com",
    )?;
    let index = &detail["assetIndex"];
    let id = safe(text(index, "id")?)?;
    let (bytes, objects) = match installed.data(&format!("minecraft/assets/indexes/{id}.json"))? {
        Some(pair) if format!("{:x}", sha1::Sha1::digest(&pair.0)) == text(index, "sha1")? => pair,
        _ => c.verified(index)?,
    };
    b.data(
        "minecraft",
        format!("minecraft/assets/indexes/{id}.json"),
        bytes,
    )?;
    assets(
        &mut b,
        &objects,
        index["totalSize"].as_u64().ok_or("metadata")?,
    )?;
    let mut natives = 0;
    for lib in list(&detail, "libraries")? {
        if !applies(lib)? {
            continue;
        }
        let file = &lib["downloads"]["artifact"];
        let name = text(lib, "name")?;
        let path = format!("minecraft/libraries/{}", text(file, "path")?);
        if name.ends_with(":natives-macos-arm64") {
            natives += 1;
        }
        b.library(name, &path)?;
        b.mojang(path, file, "libraries.minecraft.net")?;
    }
    if natives == 0 {
        return Err("rules".into());
    }
    c.step("fabricMeta");
    let base = "https://meta.fabricmc.net/v2/versions";

    let existing = installed.version("fabric_loader");
    let reuse = if let Some(v) = existing {
        installed.version("minecraft") == Some(game)
            && crate::resolve::allowed(release, "fabricloader", v)?
    } else {
        false
    };
    if pin_loader && !reuse {
        return Err("dependency".into());
    }
    let cached = if reuse {
        installed.data(&format!("{dir}/fabric.json"))?
    } else {
        None
    };
    let (loader, raw, profile) = if let Some((raw, profile)) = cached {
        (existing.ok_or("dependency")?.to_owned(), raw, profile)
    } else {
        let mut pairs = c.json(&format!("{base}/loader/{game}"))?;
        if reuse {
            if let Some(rows) = pairs.as_array_mut() {
                rows.retain(|r| r["loader"]["version"].as_str() == existing)
            }
        }
        let games = if games.is_null() {
            json!([{"version":game,"stable":true}])
        } else {
            games.clone()
        };
        // A different Minecraft release may also support the current loader.
        let preferred = existing
            .and_then(|v| {
                pairs
                    .as_array()?
                    .iter()
                    .find(|r| r["loader"]["version"] == v)
            })
            .and_then(|pair| {
                crate::resolve::base_loader(release, games.clone(), json!([pair]), major).ok()
            });
        let (v, meta) = match preferred {
            Some(pair) => pair,
            None => crate::resolve::base_loader(release, games, pairs, major)?,
        };
        let loader = safe(&v)?;
        let raw = c.fetch(&format!("{base}/loader/{game}/{loader}/profile/json"))?;
        let profile = decode(&raw)?;
        check_profile(&profile, &meta, loader)?;
        (v, raw, profile)
    };
    let loader = safe(&loader)?;
    if profile["inheritsFrom"] != game || profile["type"] != "release" {
        return Err("dependency".into());
    }
    b.versions.insert("fabric_loader".into(), loader.into());

    let mut found = false;
    for l in list(&profile, "libraries")? {
        let name = text(l, "name")?;
        let rel = maven(name)?;
        if text(l, "url")? != "https://maven.fabricmc.net/" {
            return Err("scheme".into());
        }
        let url = format!("https://maven.fabricmc.net/{rel}");
        let path = format!("minecraft/libraries/{rel}");
        let sha = if let Some(hash) = l["sha256"].as_str() {
            hash.to_owned()
        } else if let Some(e) = installed.manifest.and_then(|m| m.get(&path)) {
            e.checksum.clone()
        } else {
            String::from_utf8(c.fetch(&format!("{url}.sha256"))?)
                .map_err(|_| "metadata")?
                .trim()
                .to_owned()
        };
        if name == format!("net.fabricmc:fabric-loader:{loader}") {
            found = true
        }
        b.library(name, &path)?;
        b.add(
            "fabric_loader",
            path,
            url,
            l["size"].as_u64(),
            None,
            Some(digest(&sha, 64)?.into()),
        )?;
    }
    if !found {
        return Err("dependency".into());
    }
    let mut cp: Vec<_> = b.classpath.values().cloned().collect();
    cp.push(client);
    let mut args = detail["arguments"].clone();
    for key in ["game", "jvm"] {
        let base = args[key]
            .as_array_mut()
            .filter(|a| !a.is_empty())
            .ok_or("metadata")?;
        if let Some(extra) = profile["arguments"].get(key) {
            base.extend(extra.as_array().ok_or("metadata")?.iter().cloned())
        }
    }
    let merged = json!({"mainClass":text(&profile,"mainClass")?,"classpath":cp,"arguments":args,"logging":detail["logging"],"assets":id,"minecraft":game,"fabric_loader":loader,"java_major":major,"status":"complete"});
    b.data("fabric_loader", format!("{dir}/fabric.json"), raw)?;
    b.data(
        "fabric_loader",
        format!("{dir}/environment.json"),
        serde_json::to_vec(&merged).map_err(|_| "metadata")?,
    )?;
    if manual.is_none() {
        if let Some(version) = installed.version("java") {
            if version.split('.').next() == Some(&major.to_string())
                && crate::resolve::allowed(release, "java", version)?
                && installed.version("java_archive").is_some()
            {
                return Ok((b, None));
            }
        }
    }
    select_java(c, manual, release, major, b)
}
fn select_java(
    c: &mut Context,
    manual: Option<&str>,
    release: &Value,
    major: u64,
    mut b: Bundle,
) -> Result<(Bundle, Option<Value>)> {
    c.step("azul");
    let packages = if manual.is_none() {
        c.json(&format!("https://api.azul.com/metadata/v1/zulu/packages/?java_version={major}&os=macos&arch=arm&hw_bitness=64&archive_type=tar.gz&java_package_type=jre&javafx_bundled=false&release_status=ga&availability_types=CA&page_size=100"))?
    } else {
        json!([])
    };
    let (version, choice) = crate::resolve::base_java(release, packages, manual, major)?;
    if manual.is_some() {
        return Ok((b, None));
    }
    let uuid = safe(text(&choice, "package_uuid")?)?;
    let pkg = c.json(&format!(
        "https://api.azul.com/metadata/v1/zulu/packages/{uuid}"
    ))?;
    if pkg["package_uuid"] != uuid
        || pkg["os"] != "macos"
        || pkg["arch"] != "arm"
        || pkg["hw_bitness"] != 64
        || pkg["java_package_type"] != "jre"
        || pkg["release_status"] != "ga"
        || pkg["name"] != choice["archive"]
    {
        return Err("dependency".into());
    }
    official(text(&pkg, "download_url")?, "cdn.azul.com")?;
    b.versions.insert("java".into(), version);
    b.versions.insert(
        "java_archive".into(),
        digest(text(&pkg, "sha256_hash")?, 64)?.into(),
    );
    Ok((b, Some(pkg)))
}

fn label(m: &Manifest) -> Option<String> {
    let g = m.components.get("minecraft")?;
    let l = m.components.get("fabric_loader")?;
    if !m.kit.starts_with("net-") || safe(g).is_err() || safe(l).is_err() {
        return None;
    }
    let tag = if m.components.contains_key("mod.b173") {
        "full"
    } else {
        "base"
    };
    Some(format!("{tag}|{g}|{l}"))
}
pub(super) fn run(
    root: &Path,
    cancel: &AtomicBool,
    emit: &mut dyn FnMut(&str, i32),
) -> Result<String> {
    let start = Instant::now();
    let mut c = Context {
        client: Client::default(),
        cancel,
        emit,
        phase: "versions",
        requests: 0,
        bytes: 0,
    };
    let mut metrics = json!({});
    let result = (|| -> Result<String> {
        if !exists(root)? {
            fs::create_dir(root).map_err(io)?
        }
        let old = {
            let local = Local::new(false);
            let mut j = Job::new(root, &local, cancel, c.emit);
            j.recover()?;
            j.installed()?
        };
        let manual = crate::settings::manual_java(root)?;
        let (mut bundle, mut pkg) =
            components::plan(root, &mut c, old.as_ref(), manual.as_deref(), &mut metrics)?;
        metrics["metadata_ms"] = json!(start.elapsed().as_millis());
        let before = Instant::now();
        let mut prechecked = BTreeMap::new();
        if pkg.is_none() && manual.is_none() {
            let m = old.as_ref().ok_or("runtime")?;
            let local = Local::new(false);
            let mut verify = Job::new(root, &local, cancel, c.emit);
            let mut good = false;
            for e in m.files.iter().filter(|e| e.path.starts_with("java/")) {
                good = verify.inspect(e, &verify.path(&e.path)?, None, true)?;
                if !good {
                    break;
                }
            }
            if good && crate::java::managed(root)["version"] == m.components["java"] {
                metrics["java_checks"] = json!(verify.stats);
                prechecked = verify.verified;
            } else {
                drop(verify);
                let major = m.components["java"]
                    .split('.')
                    .next()
                    .and_then(|v| v.parse().ok())
                    .ok_or("runtime")?;
                let constraints = bundle.requirements.take();
                (bundle, pkg) = select_java(&mut c, None, &constraints, major, bundle)?;
            }
        }
        let (tree, bytes) = runtime::prepare(
            root,
            &mut c,
            &mut bundle,
            pkg,
            old.as_ref(),
            &mut prechecked,
        )?;
        metrics["java_ms"] = json!(before.elapsed().as_millis());
        metrics["archive_bytes"] = json!(bytes);
        let versions = bundle.versions.clone();
        if let Some(old) = &old {
            // Refuse unknown layouts rather than claiming their files.
            if old.kit.starts_with("net-")
                && old.files.iter().any(|e| {
                    (e.path.starts_with("minecraft/mods/")
                        && !old.components.contains_key("mods_source"))
                        || (e.path.starts_with("java/") && !e.path.starts_with("java/Zulu.jre/"))
                })
            {
                return Err("dependency".into());
            }
        }
        let mut source = Remote::new(FilePlan {
            target_versions: bundle.versions,
            files: bundle.files.into_values().collect(),
        })?;
        source.runtime.replace(tree);
        source.inline = bundle.inline;
        source.real = true;
        source.client.replace(std::mem::take(&mut c.client));
        let mut phase = "versions".to_owned();
        let mut count = 0;
        let mut events = |s: &str, p: i32| {
            // A completed batch is not the commit point of the complete installation.
            if p == 100 && s != "install" {
                return;
            }

            count += 1;
            if phase != s {
                phase = s.into()
            }
            (c.emit)(s, p);
        };
        let mut j = Job::new(root, &source, cancel, &mut events);
        j.verified = prechecked;
        j.cache = Some(verification::Cache::load(root));
        let now = Instant::now();
        let applied = j.run(false);
        metrics["stats"] = json!(j.stats);
        let cache = j.cache.take();
        drop(j);
        metrics["events"] = json!(count);
        metrics["last_stage"] = json!(phase);
        applied?;
        metrics["job_ms"] = json!(now.elapsed().as_millis());
        metrics["versions"] = json!(versions);
        let installed: Manifest = read_json(&root.join(RECORD))?;
        installed.verify()?;
        if installed.components != versions {
            return Err("manifest".into());
        }
        if let Some(mut cache) = cache {
            metrics["cache_saved"] = json!(cache.save(root, &installed).is_ok());
        }
        label(&installed).ok_or_else(|| "manifest".into())
    })();
    metrics["elapsed_ms"] = json!(start.elapsed().as_millis());
    metrics["requests"] = json!(c.requests);
    metrics["metadata_bytes"] = json!(c.bytes);
    metrics["phase"] = json!(c.phase);
    metrics["result"] = json!(match &result {
        Ok(_) => "full",
        Err(e) => e.split('|').next().unwrap_or("io"),
    });
    metrics["event"] = json!("preparation");
    super::game::session::log(metrics);
    result
}
pub(super) fn current(root: &Path) -> Option<String> {
    let m: Manifest = read_json(&root.join(RECORD)).ok()?;
    m.verify().ok()?;
    if m.components.contains_key("mods_source") {
        let local = Local::new(false);
        let mut emit = |_: &str, _| {};
        let mut job = Job::new(root, &local, &CANCEL, &mut emit);
        for entry in m
            .files
            .iter()
            .filter(|f| f.path.starts_with("minecraft/mods/"))
        {
            let path = job.path(&entry.path).ok()?;
            if !job.inspect(entry, &path, None, true).ok()? {
                return Some("modRepair".into());
            }
        }
    }
    label(&m)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::install::tests::Temp;

    #[test]
    fn mac_arm_rules() {
        let allow = json!({"action":"allow","os":{"name":"osx"}});
        for (name, wanted) in [
            ("natives-macos-arm64", true),
            ("natives-macos", false),
            ("osx-x86_64", false),
            ("osx-aarch_64", true),
        ] {
            assert_eq!(
                applies(&json!({"name":format!("org.test:lib:2:{name}"),"rules":[allow]})).unwrap(),
                wanted
            )
        }
        assert!(!applies(
            &json!({"name":"a:b:c","rules":[{"action":"allow","os":{"name":"windows"}}]})
        )
        .unwrap());
        assert!(!applies(
            &json!({"name":"a:b:c","rules":[allow,{"action":"disallow","os":{"arch":"aarch64"}}]})
        )
        .unwrap());
        assert!(applies(&json!({"name":"a:b:c","rules":[{"action":"unknown"}]})).is_err());
        assert!(maven("x:a:../b").is_err());
    }
    #[test]
    fn reject_partial_catalogues() {
        let mut b = Bundle::default();
        let obj = json!({"hash":"a".repeat(40),"size":5});
        for v in [
            json!({}),
            json!({"objects":{}}),
            json!({"objects":{"x":{"hash":"../","size":5}}}),
            json!({"objects":{"x":obj}}),
        ] {
            assert!(assets(&mut b, &v, 10).is_err());
        }
        assets(&mut b, &json!({"objects":{"one":obj,"two":obj}}), 10).unwrap();
        assert_eq!(b.files.len(), 1);
        let mut profile =
            json!({"mainClass":"Main","libraries":[{"name":"net.fabricmc:fabric-loader:1"}]});
        let meta = json!({"mainClass":{"client":"Main"},"libraries":{"common":[{"name":"a:b:c"}],"client":[]}});
        assert!(check_profile(&profile, &meta, "1").is_err());
        profile["libraries"]
            .as_array_mut()
            .unwrap()
            .push(json!({"name":"a:b:c"}));
        assert!(check_profile(&profile, &meta, "1").is_ok());
        assert!(check_profile(&profile, &meta, "2").is_err());
        b.library("a:b:1", "first").unwrap();
        assert!(b.library("a:b:2", "second").is_err());
    }
    #[test]
    fn stable_loader_and_minimum_java() {
        let r = json!({"depends":{"minecraft":"g","fabricloader":">=0.20.1"}});
        let games = json!([{"version":"g","stable":true}]);
        let pairs = json!([{"loader":{"stable":true,"version":"0.20.2"},"launcherMeta":{"min_java_version":8}},
 {"loader":{"stable":true,"version":"0.20.10"},"launcherMeta":{"min_java_version":25}},
 {"loader":{"stable":false,"version":"0.21.0"},"launcherMeta":{"min_java_version":8}}]);
        assert_eq!(
            crate::resolve::base_loader(&r, games.clone(), pairs.clone(), 25)
                .unwrap()
                .0,
            "0.20.10"
        );
        assert_eq!(
            crate::resolve::base_loader(&r, games.clone(), pairs.clone(), 21)
                .unwrap()
                .0,
            "0.20.2"
        );
        assert!(crate::resolve::base_loader(&r, games, pairs, 7).is_err());
    }
    #[test]
    fn manual_is_not_replaced() {
        let t = Temp::new();
        let settings = t.0.join("settings.json");
        let raw = br#"{"java_mode":"manual","java_path":"/missing/java"}"#;
        fs::write(&settings, raw).unwrap();
        let path = crate::settings::manual_java(&t.0).unwrap();
        assert_eq!(
            crate::resolve::base_java(&json!({}), json!([]), path.as_deref(), 25).unwrap_err(),
            "manualJava"
        );
        assert_eq!(fs::read(&settings).unwrap(), raw);
    }
    #[test]
    fn controlled_transition() {
        let t = Temp::new();
        let world = t.0.join("minecraft/saves/world.dat");
        fs::create_dir_all(world.parent().unwrap()).unwrap();
        fs::write(&world, b"player").unwrap();
        let mut previous: Option<PathBuf> = None;
        for game in ["26.4", "26.4.1"] {
            let mut b = Bundle::default();
            b.versions.insert("minecraft".into(), game.into());
            b.versions.insert("fabric_loader".into(), "0.20.1".into());
            b.data("minecraft", "minecraft/assets/common".into(), vec![7])
                .unwrap();
            b.data(
                "minecraft",
                format!("minecraft/versions/{game}/{game}.json"),
                game.as_bytes().to_vec(),
            )
            .unwrap();
            let mut src = Remote::new(FilePlan {
                target_versions: b.versions,
                files: b.files.into_values().collect(),
            })
            .unwrap();
            src.inline = b.inline;
            let cancel = AtomicBool::new(false);
            let mut cb = |_: &str, _| {};
            let mut job = Job::new(&t.0, &src, &cancel, &mut cb);
            job.run(false).unwrap();
            if let Some(path) = previous {
                assert!(!exists(&path).unwrap());
                assert_eq!((job.stats.kept, job.stats.removed), (1, 1));
            }
            previous = Some(t.0.join(format!("minecraft/versions/{game}/{game}.json")));
            assert_eq!(fs::read(&world).unwrap(), b"player");
        }
    }
    #[test]
    fn cancellation_before_each_batch() {
        let t = Temp::new();
        for (path, stage) in [
            ("java/runtime.tar.gz", "javaGet"),
            ("minecraft/versions/game.jar", "client"),
            ("minecraft/libraries/other.jar", "libraries"),
            ("minecraft/assets/objects/a", "assets"),
            ("minecraft/libraries/net/fabricmc/f.jar", "fabric"),
        ] {
            let mut b = Bundle::default();
            b.versions.insert("test".into(), "1".into());
            b.data("test", path.into(), vec![8; 1024]).unwrap();
            let mut src = Remote::new(FilePlan {
                target_versions: b.versions,
                files: b.files.into_values().collect(),
            })
            .unwrap();
            src.inline = b.inline;
            src.real = true;
            let cancel = AtomicBool::new(false);
            let mut stop = |s: &str, _: i32| {
                if s == stage {
                    cancel.store(true, Ordering::Release)
                }
            };
            let mut j = Job::new(&t.0, &src, &cancel, &mut stop);
            j.start_work().unwrap();
            assert_eq!(j.stage(&[&src.target().files[0]]).unwrap_err(), "cancel");
            assert!(!t.0.join(RECORD).exists());
        }
    }
}

#[cfg(test)]
#[test]
fn saved_metadata_needs_the_manifest_digest() {
    let t = crate::install::tests::Temp::new();
    let mut m = Local::new(false).target().clone();
    let e = &mut m.files[0];
    let raw = b"{\"id\":1}";
    e.checksum = format!("{:x}", Sha256::digest(raw));
    e.size = raw.len() as u64;
    let path = e.path.clone();
    let saved = Installed {
        root: &t.0,
        manifest: Some(&m),
    };
    assert!(saved.data(&path).unwrap().is_none());
    let file = t.0.join(&path);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, raw).unwrap();
    assert!(saved.data(&path).unwrap().is_some());
    fs::write(&file, b"{\"id\":2}").unwrap();
    assert!(saved.data(&path).unwrap().is_none());
}
