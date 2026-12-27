// Read-only component planning. No installation paths are written here.
pub(crate) mod catalog;
pub(crate) mod jar;
pub(crate) mod version;
use catalog::*;
use serde::Serialize;
use serde_json::{json, Value};
use std::{collections::BTreeMap, path::Path};
type Result<T> = std::result::Result<T, String>;
fn string(v: &Value, key: &str) -> Result<String> {
    v[key]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| format!("invalid metadata: {key}"))
}

pub(crate) fn base_loader(
    r: &Value,
    games: Value,
    mut pairs: Value,
    major: u64,
) -> Result<(String, Value)> {
    let game = string(&r["depends"], "minecraft")?;
    if !games.as_array().is_some_and(|g| {
        g.iter()
            .any(|m| m["stable"] == true && m["version"] == game)
    }) {
        return Err("dependency".into());
    }
    for pair in pairs.as_array_mut().ok_or("metadata")? {
        if !pair.is_object() {
            return Err("metadata".into());
        }
        pair["game"] = json!(game);
    }
    let request = json!({"pairs":pairs});

    for p in loaders(&request, &game).map_err(|_| "metadata")? {
        let version = string(&p["loader"], "version")?;
        if allowed(r, "fabricloader", &version)?
            && p["launcherMeta"]["min_java_version"]
                .as_u64()
                .is_some_and(|min| min <= major)
        {
            return Ok((version, p["launcherMeta"].clone()));
        }
    }
    Err("dependency".into())
}
pub(crate) fn base_java(
    r: &Value,
    mut packages: Value,
    manual: Option<&str>,
    major: u64,
) -> Result<(String, Value)> {
    let platform = json!({"arch":"aarch64","os":"macos","archive_type":"tar.gz"});
    for p in packages.as_array_mut().ok_or("metadata")? {
        if !p.is_object() {
            return Err("metadata".into());
        }
        if !p["name"]
            .as_str()
            .is_some_and(|s| s.ends_with("-macosx_aarch64.tar.gz") && s.contains("-jre"))
        {
            continue;
        }
        for k in ["arch", "os", "archive_type"] {
            p[k] = platform[k].clone()
        }
        p["release_status"] = json!("ga");
        p["java_package_type"] = json!("jre");
    }
    let req = json!({"packages":packages,"manual_java":manual,"platform":platform});

    for (v, p) in java(&req, major).map_err(|_| {
        if manual.is_some() {
            "manualJava"
        } else {
            "azulMissing"
        }
    })? {
        if allowed(r, "java", &v)? {
            return Ok((v, p));
        }
    }
    Err("dependency".into())
}

pub(crate) fn allowed(r: &Value, id: &str, v: &str) -> Result<bool> {
    if let Some(mods) = r["constraints"].as_array() {
        for m in mods {
            for (key, required) in [("depends", true), ("breaks", false)] {
                if let Some(rule) = m[key].get(id) {
                    let pred: Vec<String> =
                        serde_json::from_value(rule.clone()).map_err(|_| "metadata")?;
                    if version::matches(v, &pred)? != required {
                        return Ok(false);
                    }
                }
            }
        }
        Ok(true)
    } else {
        version::matches(v, &[string(&r["depends"], id)?])
    }
}
