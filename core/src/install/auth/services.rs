use super::*;
use crate::http::Client;
const MC: &str = "https://api.minecraftservices.com";
pub(super) trait Exchange {
    fn request_id(&self) -> Result<String> {
        String::from_utf8(native(7, &[])?).map_err(|_| "authStorage")
    }
    fn call(
        &mut self,
        stage: &'static str,
        url: &str,
        headers: Vec<String>,
        body: Option<String>,
    ) -> Result<Value>;
}
pub(super) struct Live<'a>(pub Client, pub &'a AtomicBool);
impl Exchange for Live<'_> {
    fn call(
        &mut self,
        stage: &'static str,
        url: &str,
        headers: Vec<String>,
        body: Option<String>,
    ) -> Result<Value> {
        check_cancel(self.1)?;
        event(stage, "start");
        let (code, v) = self
            .0
            .identity(url, &headers, body.as_deref().map(str::as_bytes), self.1)
            .map_err(|e| match e.as_str() {
                "cancel" => "authCancel",
                "timeout" => "authTimeout",
                "dns" | "connect" => "authNetwork",
                _ => stage,
            })?;
        response(stage, code, v)
    }
}
fn response(stage: &'static str, code: u32, v: Value) -> Result<Value> {
    if code == 200 && v.is_object() {
        return Ok(v);
    }
    if code >= 500 || code == 429 {
        return Err(stage);
    }
    if stage == "authMicrosoft" {
        return Err(match v["error"].as_str() {
            Some(
                "invalid_grant" | "interaction_required" | "login_required" | "consent_required",
            ) => "authAgain",
            Some("invalid_client" | "unauthorized_client") => "authRegistration",
            Some("access_denied") => "authRestricted",
            _ => stage,
        });
    }
    if stage == "authXbox" && v["XErr"].as_u64().is_some() {
        return Err("authRestricted");
    }
    if stage == "authProfile" && code == 404 {
        return Err("authNoProfile");
    }
    if stage == "authMinecraft"
        && ["error", "errorMessage", "developerMessage"]
            .iter()
            .any(|k| {
                v[*k]
                    .as_str()
                    .is_some_and(|s| s.to_ascii_lowercase().contains("registration"))
            })
    {
        return Err("authApproval");
    }
    if code == 401 {
        return Err("authAgain");
    }
    if stage == "authMinecraft" && code == 403 {
        return Err("authMinecraft");
    }
    if code == 403 {
        return Err("authRestricted");
    }
    Err(stage)
}
fn string<'a>(v: &'a Value, k: &str, err: &'static str) -> Result<&'a str> {
    v[k].as_str()
        .filter(|x| !x.is_empty() && x.len() < 32768 && x.bytes().all(|b| b.is_ascii_graphic()))
        .ok_or(err)
}
fn launch_xuid(xui: &Value, mc: &Value, bearer: &str) -> Option<String> {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
    fn number(value: &Value) -> Option<String> {
        let n = value
            .as_u64()
            .or_else(|| value.as_str()?.parse::<u64>().ok())?;
        (n > 0).then(|| n.to_string())
    }
    number(&xui["xid"])
        .or_else(|| number(&mc["xuid"]))
        .or_else(|| {
            let bytes = URL_SAFE_NO_PAD.decode(bearer.split('.').nth(1)?).ok()?;
            let payload: Value = serde_json::from_slice(&bytes).ok()?;
            number(&payload["xuid"])
        })
        .or_else(|| number(&mc["username"]))
}
pub(super) fn exchange(
    t: &mut impl Exchange,
    client: &str,
    form: String,
    previous: Option<&Binding>,
) -> Result<(Binding, Session)> {
    let ms = t.call(
        "authMicrosoft",
        &format!("{MS}/token"),
        vec!["Content-Type: application/x-www-form-urlencoded".into()],
        Some(form),
    )?;
    let access = string(&ms, "access_token", "authMicrosoft")?;
    let refresh = if ms.get("refresh_token").is_none() {
        previous.ok_or("authMicrosoft")?.refresh.clone()
    } else {
        string(&ms, "refresh_token", "authMicrosoft")?.to_owned()
    };
    let xbox = || {
        vec![
            "Content-Type: application/json".into(),
            "Accept: application/json".into(),
            "x-xbl-contract-version: 1".into(),
        ]
    };
    let user=t.call("authXbox","https://user.auth.xboxlive.com/user/authenticate",xbox(),Some(json!({
        "Properties":{"AuthMethod":"RPS","SiteName":"user.auth.xboxlive.com","RpsTicket":format!("d={access}")},
        "RelyingParty":"http://auth.xboxlive.com","TokenType":"JWT"}).to_string()))?;
    let token = string(&user, "Token", "authXbox")?;
    let claims=t.call("authXbox","https://xsts.auth.xboxlive.com/xsts/authorize",xbox(),Some(json!({
        "Properties":{"SandboxId":"RETAIL","UserTokens":[token]},"RelyingParty":"rp://api.minecraftservices.com/","TokenType":"JWT"}).to_string()))?;
    let ticket = string(&claims, "Token", "authXbox")?;
    let xui = &claims["DisplayClaims"]["xui"][0];
    let hash = string(xui, "uhs", "authXbox")?;
    if user["DisplayClaims"]["xui"][0]["uhs"]
        .as_str()
        .is_some_and(|s| s != hash)
    {
        return Err("authXbox");
    }
    let start = Instant::now();
    let mc = t.call(
        "authMinecraft",
        &format!("{MC}/launcher/login"),
        vec!["Content-Type: application/json".into()],
        Some(
            json!({"platform":"PC_LAUNCHER","xtoken":format!("XBL3.0 x={hash};{ticket}")})
                .to_string(),
        ),
    )?;
    let bearer = string(&mc, "access_token", "authMinecraft")?;
    let seconds = mc["expires_in"]
        .as_u64()
        .filter(|s| *s > 90)
        .ok_or("authMinecraft")?
        .min(86400);
    let headers = || vec![format!("Authorization: Bearer {bearer}")];
    let request_id = t.request_id()?;
    let rights = t.call(
        "authRights",
        &format!("{MC}/entitlements/license?requestId={request_id}"),
        headers(),
        None,
    )?;
    let items = rights["items"].as_array().ok_or("authRights")?;
    if items.iter().any(|x| x["name"].as_str().is_none()) {
        return Err("authRights");
    }
    if !items.iter().any(|x| x["name"] == "game_minecraft") {
        return Err("authNoGame");
    }
    let profile = t.call(
        "authProfile",
        &format!("{MC}/minecraft/profile"),
        headers(),
        None,
    )?;
    let uuid = string(&profile, "id", "authProfile")?.to_ascii_lowercase();
    let name = profile["name"]
        .as_str()
        .filter(|s| !s.trim().is_empty() && s.len() <= 128 && !s.chars().any(char::is_control))
        .ok_or("authProfile")?;
    if uuid.len() != 32 || !uuid.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("authProfile");
    }
    if previous.is_some_and(|p| p.uuid != uuid) {
        return Err("authAgain");
    }
    // Only a launch parameter. Authorization and the profile above always come
    // from the HTTPS services. Never grant rights on the basis of token claims.
    let xuid = launch_xuid(xui, &mc, bearer).ok_or("authXbox")?;
    let binding = Binding {
        uuid,
        name: name.into(),
        client: client.into(),
        refresh,
    };
    let session = Session {
        expires: start + Duration::from_secs(seconds - 60),
        access: bearer.into(),
        xuid: xuid.into(),
        id: binding.id(),
    };
    Ok((binding, session))
}
#[cfg(test)]
mod tests {
    use super::*;
    struct Mock(std::collections::VecDeque<Value>);
    impl Exchange for Mock {
        fn request_id(&self) -> Result<String> {
            Ok("test".into())
        }
        fn call(
            &mut self,
            _: &'static str,
            url: &str,
            _: Vec<String>,
            _: Option<String>,
        ) -> Result<Value> {
            assert!(url.starts_with("https://"));
            self.0.pop_front().ok_or("authNetwork")
        }
    }
    fn sample() -> Mock {
        Mock(
            [
                json!({"access_token":"test","refresh_token":"rotated"}),
                json!({"Token":"test"}),
                json!({"Token":"test","DisplayClaims":{"xui":[{"uhs":"1","xid":"2"}]}}),
                json!({"access_token":"game","expires_in":3600}),
                json!({"items":[{"name":"game_minecraft"}]}),
                json!({"id":"a".repeat(32),"name":"Ab"}),
            ]
            .into(),
        )
    }
    #[test]
    fn official_identity_and_refresh() {
        let (mut b, mut s) = exchange(&mut sample(), "test", "".into(), None).unwrap();
        assert_eq!(b.name, "Ab");
        assert!(s.valid(&b));
        s.expires = Instant::now();
        assert!(!s.valid(&b));
        b.refresh = "old".into();
        let (new, _) = exchange(&mut sample(), "test", "".into(), Some(&b)).unwrap();
        assert_eq!(new.refresh, "rotated");
        assert_eq!(b.refresh, "old");
        b.uuid = "b".repeat(32);
        assert!(matches!(
            exchange(&mut sample(), "test", "".into(), Some(&b)),
            Err("authAgain")
        ));
    }
    #[test]
    fn ownership_and_missing_profile() {
        let mut mock = sample();
        mock.0[4] = json!({"items":[]});
        assert!(matches!(
            exchange(&mut mock, "test", "".into(), None),
            Err("authNoGame")
        ));
        let mut mock = sample();
        mock.0.pop_back();
        assert!(matches!(
            exchange(&mut mock, "test", "".into(), None),
            Err("authNetwork")
        ));
        assert_eq!(
            response("authProfile", 404, json!({})).unwrap_err(),
            "authNoProfile"
        );
    }
    #[test]
    fn service_errors() {
        for (stage, code, v, expected) in [
            (
                "authMicrosoft",
                400,
                json!({"error":"invalid_grant"}),
                "authAgain",
            ),
            ("authMicrosoft", 503, json!({}), "authMicrosoft"),
            (
                "authXbox",
                401,
                json!({"XErr":2148916238u64}),
                "authRestricted",
            ),
            (
                "authMinecraft",
                403,
                json!({"error":"Invalid app registration"}),
                "authApproval",
            ),
            ("authRights", 503, json!({}), "authRights"),
        ] {
            assert_eq!(response(stage, code, v).unwrap_err(), expected)
        }
    }
}
