use super::*;
use serde::Deserialize;

use std::{
    fs::File,
    io::{Cursor, Read, Seek},
};
use zip::ZipArchive;
pub(crate) type Rules = BTreeMap<String, Vec<String>>;

#[derive(Clone, Debug, Serialize)]
pub(crate) struct Mod {
    pub id: String,
    pub version: String,
    pub environment: String,
    pub provides: Vec<String>,
    pub depends: Rules,
    pub recommends: Rules,
    pub suggests: Rules,
    pub conflicts: Rules,
    pub breaks: Rules,
}
#[derive(Deserialize)]
struct Nested {
    file: String,
}
fn strings(v: &Value) -> Result<Vec<String>> {
    if let Some(s) = v.as_str() {
        return Ok(vec![s.into()]);
    }
    serde_json::from_value(v.clone()).map_err(|_| format!("invalid dependency predicate {v}"))
}
fn rules(v: &Value, key: &str) -> Result<Rules> {
    let Some(map) = v.get(key) else {
        return Ok(Rules::new());
    };
    map.as_object()
        .ok_or_else(|| format!("invalid {key}"))?
        .iter()
        .map(|(id, val)| Ok((id.clone(), strings(val)?)))
        .collect()
}
fn entry<R: Read + Seek>(
    z: &mut ZipArchive<R>,
    path: &str,
    max: u64,
    budget: &mut u64,
) -> Result<Vec<u8>> {
    let f = z.by_name(path).map_err(|e| format!("JAR {path}: {e}"))?;
    if f.size() > max || f.size() > *budget || f.enclosed_name().is_none() {
        return Err(format!("JAR entry too large or unsafe: {path}"));
    }
    let size = f.size();
    let mut data = vec![];
    f.take(size + 1)
        .read_to_end(&mut data)
        .map_err(|e| format!("JAR {path}: {e}"))?;
    if data.len() as u64 != size {
        return Err(format!("JAR size mismatch: {path}"));
    }
    *budget -= size;
    Ok(data)
}
fn visit<R: Read + Seek>(
    input: R,
    depth: usize,
    budget: &mut u64,
    out: &mut Vec<Mod>,
) -> Result<()> {
    if depth > 6 || out.len() >= 256 {
        return Err("JAR nesting limit".into());
    }
    let mut z = ZipArchive::new(input).map_err(|e| format!("JAR: {e}"))?;
    if z.len() > 100000 {
        return Err("JAR entry limit".into());
    }
    let bytes = entry(&mut z, "fabric.mod.json", 512 * 1024, budget)?;
    let v: Value = serde_json::from_slice(&bytes).map_err(|e| format!("fabric.mod.json: {e}"))?;
    if v["schemaVersion"] != 1 {
        return Err(format!("unsupported schemaVersion {}", v["schemaVersion"]));
    }
    let id = string(&v, "id")?;
    if !id.starts_with(|c: char| c.is_ascii_lowercase())
        || !(2..=64).contains(&id.len())
        || !id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_-".contains(&b))
    {
        return Err(format!("invalid Fabric id {id}"));
    }
    let environment = if v.get("environment").is_some() {
        string(&v, "environment")?
    } else {
        "*".into()
    };
    if !matches!(environment.as_str(), "*" | "client" | "server") {
        return Err(format!("{id}: invalid environment"));
    }
    let list = |key: &str| v.get(key).cloned().unwrap_or_else(|| json!([]));
    let m = Mod {
        id,
        version: string(&v, "version")?,
        environment,
        provides: serde_json::from_value(list("provides")).map_err(|_| "invalid provides")?,
        depends: rules(&v, "depends")?,
        recommends: rules(&v, "recommends")?,
        suggests: rules(&v, "suggests")?,
        conflicts: rules(&v, "conflicts")?,
        breaks: rules(&v, "breaks")?,
    };
    let server = m.environment == "server";
    out.push(m);
    if server {
        return Ok(());
    }
    for nested in serde_json::from_value::<Vec<Nested>>(list("jars")).map_err(|_| "invalid jars")? {
        let bytes = entry(&mut z, &nested.file, 16 * 1024 * 1024, budget)?;
        visit(Cursor::new(bytes), depth + 1, budget, out)?;
    }
    Ok(())
}
pub(crate) fn inspect(path: &Path) -> Result<Vec<Mod>> {
    let f = File::open(path).map_err(|_| "jar")?;
    if f.metadata().map_err(|_| "jar")?.len() > 128 * 1024 * 1024 {
        return Err("jar".into());
    }
    let mut out = vec![];
    visit(f, 0, &mut (64 * 1024 * 1024), &mut out)?;
    Ok(out)
}

pub(crate) fn from_bytes(data: &[u8]) -> Result<Vec<Mod>> {
    let mut mods = vec![];
    visit(Cursor::new(data), 0, &mut (64 * 1024 * 1024), &mut mods)?;
    Ok(mods)
}
