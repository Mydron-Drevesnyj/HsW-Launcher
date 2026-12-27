use super::*;
use time::{format_description::well_known::Rfc3339, OffsetDateTime};
pub(super) fn date(s: &str) -> Result<i128> {
    OffsetDateTime::parse(s, &Rfc3339)
        .map(|t| t.unix_timestamp_nanos())
        .map_err(|_| format!("invalid publication date {s}"))
}
pub(super) fn array<'a>(v: &'a Value, key: &str) -> Result<&'a Vec<Value>> {
    v[key]
        .as_array()
        .ok_or_else(|| format!("invalid metadata: {key}"))
}
pub(crate) fn games(input: &Value) -> Result<Vec<String>> {
    let mut out = vec![];
    for m in array(&input["minecraft"], "versions")? {
        let id = string(m, "id")?;
        if m["type"] == "release"
            && array(input, "fabric_games")?
                .iter()
                .any(|f| f["version"] == id && f["stable"] == true)
        {
            out.push((date(&string(m, "releaseTime")?)?, id))
        }
    }
    out.sort_by(|a, b| b.cmp(a));
    Ok(out.into_iter().map(|(_, id)| id).collect())
}
pub(super) fn loaders<'a>(input: &'a Value, mc: &str) -> Result<Vec<&'a Value>> {
    let mut out = vec![];
    for pair in array(input, "pairs")? {
        if pair["game"] != mc || pair["loader"]["stable"] != true {
            continue;
        }
        let v = string(&pair["loader"], "version")?;
        if v.contains('-') {
            continue;
        }
        out.push((version::parse(&v)?, pair));
    }
    out.sort_by(|a, b| b.0.cmp(&a.0));
    Ok(out.into_iter().map(|(_, pair)| pair).collect())
}
pub(super) fn java(input: &Value, major: u64) -> Result<Vec<(String, Value)>> {
    if let Some(path) = input["manual_java"].as_str() {
        let (_, version) = crate::java::inspect(path).map_err(|e| format!("manual Java: {e}"))?;
        if version.split('.').next() != Some(&major.to_string()) {
            return Err(format!(
                "manual Java {version}, Minecraft requires Java {major}"
            ));
        }
        return Ok(vec![(
            version,
            json!({"source":"manual","external":true,"reason":"user-selected compatible Java"}),
        )]);
    }
    let platform = &input["platform"];
    for field in ["os", "arch", "archive_type"] {
        string(platform, field)?;
    }
    let mut choices = vec![];
    for pkg in array(input, "packages")? {
        if pkg["product"] != "zulu"
            || pkg["os"] != platform["os"]
            || pkg["arch"] != platform["arch"]
            || pkg["archive_type"] != platform["archive_type"]
            || pkg["release_status"] != "ga"
            || pkg["availability_type"] != "CA"
            || pkg["java_package_type"] != "jre"
        {
            continue;
        }
        let parts: Vec<u32> =
            serde_json::from_value(pkg["java_version"].clone()).map_err(|_| "Azul java_version")?;
        if parts.first().copied().map(u64::from) != Some(major) {
            continue;
        }
        let build: Vec<u32> = serde_json::from_value(pkg["distro_version"].clone())
            .map_err(|_| "Azul distro_version")?;
        choices.push((parts, build, string(pkg, "name")?, pkg));
    }
    choices.sort_by(|a, b| (&a.0, &a.1, &a.2).cmp(&(&b.0, &b.1, &b.2)));
    if choices.is_empty() {
        return Err(format!("no Azul Zulu Java {major} archive for {platform}"));
    }
    Ok(choices.into_iter().rev().map(|(parts,build,name,pkg)|{
        let version=parts.iter().map(u32::to_string).collect::<Vec<_>>().join(".");
        (version,json!({
            "source":"Azul Zulu","archive":name,"platform":platform,"distro_version":build,
            "package_uuid":pkg["package_uuid"],
            "reason":format!("Minecraft javaVersion.majorVersion = {major}, newest matching GA build")
        }))
    }).collect())
}
