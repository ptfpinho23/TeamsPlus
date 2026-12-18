//! Sign-in with the Microsoft identity platform as a public client: authorization code flow with
//! PKCE, the system browser, and a one-shot listener on a loopback port for the redirect.
//! Only the refresh token is kept between runs, in the operating system's credential store.

use std::{
    fmt,
    sync::Arc,
    time::{Duration, Instant},
};

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use rand::RngCore;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::Mutex,
};
use url::Url;

use crate::{store::TokenStore, Error, Result};

pub const DEFAULT_AUTHORITY: &str = "https://login.microsoftonline.com/";

/// Delegated Microsoft Graph permissions Teams+ asks for. `ChannelMessage.Read.All` and
/// `ChannelMessage.ReadWrite` need an administrator's approval in most organisations;
/// everything else a user can approve alone.
///
/// - `openid` returns an ID token, read only for the tenant ID that marking a chat as read needs;
/// - `User.ReadBasic.All` finds people for a new chat or a mention;
/// - `ChannelMessage.ReadWrite` edits and deletes your own channel messages;
/// - `Presence.ReadWrite` sets your status.
pub const DEFAULT_SCOPES: &[&str] = &[
    "offline_access",
    "openid",
    "User.Read",
    "User.ReadBasic.All",
    "Chat.ReadWrite",
    "Team.ReadBasic.All",
    "Channel.ReadBasic.All",
    "ChannelMessage.Read.All",
    "ChannelMessage.Send",
    "ChannelMessage.ReadWrite",
    "Presence.Read.All",
    "Presence.ReadWrite",
    "Calendars.Read",
];

/// How long the browser has to come back with a code.
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(300);
/// Access tokens are renewed this long before they expire.
const EXPIRY_MARGIN: Duration = Duration::from_secs(120);

#[derive(Debug, Clone)]
pub struct AuthConfig {
    pub client_id: String,
    pub tenant: String,
    pub scopes: Vec<String>,
    /// Permissions of other services (not Microsoft Graph) to ask consent for during sign-in,
    /// so a token for them can be requested later without another browser round trip.
    pub consent_scopes: Vec<String>,
    pub authority: Url,
}

impl AuthConfig {
    /// `client_id` is the app registration's Application (client) ID. `tenant` is the Directory
    /// (tenant) ID, a verified domain, or `organizations` for any work or school account.
    pub fn new(client_id: &str, tenant: &str) -> Result<Self> {
        let client_id = client_id.trim();
        let tenant = tenant.trim();
        if !is_guid(client_id) {
            return Err(Error::Rejected(
                "The Application (client) ID should look like 00000000-0000-0000-0000-000000000000.".into(),
            ));
        }
        if !is_valid_tenant(tenant) {
            return Err(Error::Rejected(
                "The tenant should be a Directory (tenant) ID, a domain such as contoso.com, or \"organizations\"."
                    .into(),
            ));
        }
        Ok(Self {
            client_id: client_id.to_ascii_lowercase(),
            tenant: tenant.to_ascii_lowercase(),
            scopes: DEFAULT_SCOPES.iter().map(|s| s.to_string()).collect(),
            consent_scopes: Vec::new(),
            authority: Url::parse(DEFAULT_AUTHORITY).expect("valid constant URL"),
        })
    }

    fn endpoint(&self, leaf: &str) -> Result<Url> {
        let mut url = self.authority.clone();
        url.path_segments_mut().map_err(|_| Error::InvalidId(self.authority.to_string()))?.pop_if_empty().extend([
            self.tenant.as_str(),
            "oauth2",
            "v2.0",
            leaf,
        ]);
        Ok(url)
    }

    fn scope(&self) -> String {
        self.scopes.join(" ")
    }

    /// Everything consent is asked for at sign-in. Tokens are still issued per service.
    fn consent_scope(&self) -> String {
        self.scopes.iter().chain(&self.consent_scopes).map(String::as_str).collect::<Vec<_>>().join(" ")
    }
}

pub fn is_guid(s: &str) -> bool {
    let groups: Vec<&str> = s.split('-').collect();
    groups.len() == 5
        && groups.iter().zip([8, 4, 4, 4, 12]).all(|(g, n)| g.len() == n && g.chars().all(|c| c.is_ascii_hexdigit()))
}

fn is_valid_tenant(s: &str) -> bool {
    is_guid(s)
        || matches!(s, "organizations" | "common")
        || (s.contains('.')
            && s.len() <= 253
            && !s.starts_with(['.', '-'])
            && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-'))
}

/// Proof Key for Code Exchange (RFC 7636), S256 method.
pub struct Pkce {
    pub verifier: String,
    pub challenge: String,
}

impl Pkce {
    pub fn generate() -> Self {
        Self::from_verifier(random_token(32))
    }

    pub fn from_verifier(verifier: String) -> Self {
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        Self { verifier, challenge }
    }
}

fn random_token(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    rand::thread_rng().fill_bytes(&mut buf);
    URL_SAFE_NO_PAD.encode(buf)
}

pub fn authorize_url(cfg: &AuthConfig, redirect_uri: &str, state: &str, challenge: &str) -> Result<Url> {
    let mut url = cfg.endpoint("authorize")?;
    url.query_pairs_mut()
        .append_pair("client_id", &cfg.client_id)
        .append_pair("response_type", "code")
        .append_pair("redirect_uri", redirect_uri)
        .append_pair("response_mode", "query")
        .append_pair("scope", &cfg.consent_scope())
        .append_pair("state", state)
        .append_pair("code_challenge", challenge)
        .append_pair("code_challenge_method", "S256")
        .append_pair("prompt", "select_account");
    Ok(url)
}

#[derive(Clone)]
pub struct Tokens {
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub expires_at: Instant,
    /// The signed-in user's tenant, from the ID token when the service sent one.
    pub tenant_id: Option<String>,
}

impl fmt::Debug for Tokens {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Tokens")
            .field("access_token", &"<hidden>")
            .field("refresh_token", &self.refresh_token.as_ref().map(|_| "<hidden>"))
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: Option<String>,
    refresh_token: Option<String>,
    id_token: Option<String>,
    expires_in: Option<u64>,
    error: Option<String>,
    error_description: Option<String>,
    #[serde(default)]
    error_codes: Vec<u64>,
}

async fn token_request(
    http: &reqwest::Client,
    cfg: &AuthConfig,
    form: &[(&str, &str)],
    refreshing: bool,
) -> Result<Tokens> {
    let response = http.post(cfg.endpoint("token")?).form(form).send().await?;
    let status = response.status();
    let text = response.text().await?;
    let body: TokenResponse = serde_json::from_str(&text).map_err(|_| {
        Error::Auth(format!("the sign-in service answered {status} with something Teams+ could not read"))
    })?;
    if let Some(access_token) = body.access_token {
        return Ok(Tokens {
            access_token,
            refresh_token: body.refresh_token,
            expires_at: Instant::now() + Duration::from_secs(body.expires_in.unwrap_or(3600)),
            tenant_id: body.id_token.as_deref().and_then(tenant_of),
        });
    }
    let code = body.error.unwrap_or_else(|| status.to_string());
    // The service appends trace and correlation IDs on later lines; the first line is the message.
    let description = body.error_description.unwrap_or_default();
    let description = description.lines().next().unwrap_or_default().trim().to_string();
    if code == "consent_required" || body.error_codes.contains(&65001) {
        return Err(Error::ConsentRequired(format!(
            "An administrator needs to approve Teams+'s permissions for your organisation. ({description})"
        )));
    }
    if refreshing && matches!(code.as_str(), "invalid_grant" | "interaction_required") {
        return Err(Error::SessionExpired);
    }
    Err(Error::Auth(format!("{code}: {description}")))
}

/// The tenant ID (`tid`) inside an ID token. The token arrived over TLS straight from the
/// sign-in service and is used only as an identifier, so its signature is not checked.
fn tenant_of(id_token: &str) -> Option<String> {
    #[derive(Deserialize)]
    struct Claims {
        tid: Option<String>,
    }
    let payload = id_token.split('.').nth(1)?;
    let bytes = URL_SAFE_NO_PAD.decode(payload.trim_end_matches('=')).ok()?;
    let claims: Claims = serde_json::from_slice(&bytes).ok()?;
    claims.tid.filter(|tid| is_guid(tid))
}

pub async fn exchange_code(
    http: &reqwest::Client,
    cfg: &AuthConfig,
    code: &str,
    verifier: &str,
    redirect_uri: &str,
) -> Result<Tokens> {
    let scope = cfg.scope();
    let form = [
        ("client_id", cfg.client_id.as_str()),
        ("grant_type", "authorization_code"),
        ("code", code),
        ("redirect_uri", redirect_uri),
        ("code_verifier", verifier),
        ("scope", scope.as_str()),
    ];
    token_request(http, cfg, &form, false).await
}

pub async fn refresh(http: &reqwest::Client, cfg: &AuthConfig, refresh_token: &str) -> Result<Tokens> {
    refresh_scoped(http, cfg, refresh_token, &cfg.scope()).await
}

/// Redeems the refresh token for an access token with the given space-separated scopes, which
/// must all belong to one service.
async fn refresh_scoped(http: &reqwest::Client, cfg: &AuthConfig, refresh_token: &str, scope: &str) -> Result<Tokens> {
    let form = [
        ("client_id", cfg.client_id.as_str()),
        ("grant_type", "refresh_token"),
        ("refresh_token", refresh_token),
        ("scope", scope),
    ];
    let mut tokens = token_request(http, cfg, &form, true).await?;
    // The service usually rotates the refresh token; keep the old one if it did not.
    if tokens.refresh_token.is_none() {
        tokens.refresh_token = Some(refresh_token.to_string());
    }
    Ok(tokens)
}

/// A listener on 127.0.0.1 at a port chosen by the operating system. The browser is sent back
/// to it with the authorization code.
pub struct Loopback {
    listener: TcpListener,
    pub redirect_uri: String,
}

enum Outcome {
    Code(String),
    Failed(Error),
    Ignored,
}

impl Loopback {
    pub async fn bind() -> Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let port = listener.local_addr()?.port();
        Ok(Self { listener, redirect_uri: format!("http://localhost:{port}") })
    }

    /// Waits for the redirect carrying `state`. Requests without the expected state (a stray
    /// favicon request, or another page probing the port) are answered and ignored.
    pub async fn wait_for_code(&self, state: &str) -> Result<String> {
        loop {
            let (stream, _) = self.listener.accept().await?;
            match tokio::time::timeout(Duration::from_secs(10), answer(stream, state)).await {
                Ok(Outcome::Code(code)) => return Ok(code),
                Ok(Outcome::Failed(e)) => return Err(e),
                Ok(Outcome::Ignored) | Err(_) => continue,
            }
        }
    }
}

async fn answer(mut stream: TcpStream, state: &str) -> Outcome {
    let mut buf = Vec::with_capacity(2048);
    let mut chunk = [0u8; 2048];
    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
        match stream.read(&mut chunk).await {
            Ok(0) | Err(_) => return Outcome::Ignored,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
        if buf.len() > 16 * 1024 {
            return Outcome::Ignored;
        }
    }
    let request = String::from_utf8_lossy(&buf);
    let target = request
        .lines()
        .next()
        .and_then(|line| line.strip_prefix("GET "))
        .and_then(|rest| rest.split(' ').next())
        .unwrap_or("");
    let outcome = parse_redirect(target, state);
    let (status, message) = match &outcome {
        Outcome::Code(_) => ("200 OK", "You are signed in. You can close this tab and go back to Teams+."),
        Outcome::Failed(_) => ("200 OK", "Sign-in did not complete. Go back to Teams+ for details."),
        Outcome::Ignored => ("404 Not Found", "Nothing here."),
    };
    let page = format!(
        "<!doctype html><meta charset=utf-8><title>Teams+</title>\
         <body style=\"font:16px system-ui;margin:4rem auto;max-width:32rem;text-align:center\">\
         <p>{message}</p>"
    );
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\
         Cache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\n{page}",
        page.len()
    );
    let _ = stream.write_all(response.as_bytes()).await;
    let _ = stream.shutdown().await;
    outcome
}

fn parse_redirect(target: &str, state: &str) -> Outcome {
    if !target.starts_with("/?") {
        return Outcome::Ignored;
    }
    let Ok(url) = Url::parse(&format!("http://localhost{target}")) else { return Outcome::Ignored };
    let param = |name: &str| url.query_pairs().find(|(k, _)| k == name).map(|(_, v)| v.into_owned());
    if param("state").as_deref() != Some(state) {
        return Outcome::Ignored;
    }
    if let Some(code) = param("code").filter(|c| !c.is_empty()) {
        return Outcome::Code(code);
    }
    match param("error") {
        Some(error) => {
            let description = param("error_description").unwrap_or_default();
            let description = description.lines().next().unwrap_or_default().to_string();
            if error == "consent_required" || description.contains("AADSTS65001") {
                Outcome::Failed(Error::ConsentRequired(format!(
                    "An administrator needs to approve Teams+'s permissions for your organisation. ({description})"
                )))
            } else if error == "access_denied" {
                Outcome::Failed(Error::Auth("sign-in was cancelled".into()))
            } else {
                Outcome::Failed(Error::Auth(format!("{error}: {description}")))
            }
        }
        None => Outcome::Ignored,
    }
}

/// The signed-in user's tokens. Access tokens stay in memory; the refresh token is also saved
/// in the token store so the next run starts signed in.
pub struct Session {
    cfg: AuthConfig,
    http: reqwest::Client,
    store: Arc<dyn TokenStore>,
    tokens: Mutex<Option<Tokens>>,
}

impl Session {
    pub fn new(cfg: AuthConfig, http: reqwest::Client, store: Arc<dyn TokenStore>) -> Self {
        Self { cfg, http, store, tokens: Mutex::new(None) }
    }

    pub fn config(&self) -> &AuthConfig {
        &self.cfg
    }

    fn store_key(&self) -> String {
        format!("refresh-token:{}:{}", self.cfg.tenant, self.cfg.client_id)
    }

    /// True if there are tokens in memory or a saved refresh token.
    pub async fn is_signed_in(&self) -> Result<bool> {
        if self.tokens.lock().await.is_some() {
            return Ok(true);
        }
        Ok(self.store.load(&self.store_key())?.is_some())
    }

    /// Runs the browser sign-in. `open_browser` receives the address to open in the system
    /// browser.
    pub async fn sign_in<F>(&self, open_browser: F) -> Result<()>
    where
        F: FnOnce(&str) -> Result<()>,
    {
        let loopback = Loopback::bind().await?;
        let pkce = Pkce::generate();
        let state = random_token(16);
        let url = authorize_url(&self.cfg, &loopback.redirect_uri, &state, &pkce.challenge)?;
        open_browser(url.as_str())?;
        let code = tokio::time::timeout(SIGN_IN_TIMEOUT, loopback.wait_for_code(&state))
            .await
            .map_err(|_| Error::Timeout)??;
        let tokens = exchange_code(&self.http, &self.cfg, &code, &pkce.verifier, &loopback.redirect_uri).await?;
        let mut guard = self.tokens.lock().await;
        self.keep(&mut guard, tokens)?;
        Ok(())
    }

    fn keep(&self, slot: &mut Option<Tokens>, mut tokens: Tokens) -> Result<String> {
        if let Some(refresh_token) = &tokens.refresh_token {
            self.store.save(&self.store_key(), refresh_token)?;
        }
        if tokens.tenant_id.is_none() {
            tokens.tenant_id = slot.as_ref().and_then(|previous| previous.tenant_id.clone());
        }
        let access_token = tokens.access_token.clone();
        *slot = Some(tokens);
        Ok(access_token)
    }

    /// A valid access token, renewed first if it is about to expire. Concurrent callers wait
    /// for a single renewal.
    pub async fn access_token(&self) -> Result<String> {
        let mut guard = self.tokens.lock().await;
        if let Some(tokens) = guard.as_ref() {
            if tokens.expires_at > Instant::now() + EXPIRY_MARGIN {
                return Ok(tokens.access_token.clone());
            }
        }
        let refresh_token = match guard.as_ref().and_then(|t| t.refresh_token.clone()) {
            Some(token) => token,
            None => self.store.load(&self.store_key())?.ok_or(Error::NotSignedIn)?,
        };
        match refresh(&self.http, &self.cfg, &refresh_token).await {
            Ok(tokens) => self.keep(&mut guard, tokens),
            Err(Error::SessionExpired) => {
                *guard = None;
                self.store.delete(&self.store_key())?;
                Err(Error::SessionExpired)
            }
            Err(e) => Err(e),
        }
    }

    /// An access token for another service than Microsoft Graph, from the same sign-in.
    /// Nothing is cached here, because callers ask rarely (about once an hour during a call).
    ///
    /// If the service refuses because the user has not agreed to these permissions, the error
    /// is `ConsentRequired`: signing in again asks for them.
    pub async fn token_for(&self, scopes: &[&str]) -> Result<String> {
        let mut guard = self.tokens.lock().await;
        let refresh_token = match guard.as_ref().and_then(|t| t.refresh_token.clone()) {
            Some(token) => token,
            None => self.store.load(&self.store_key())?.ok_or(Error::NotSignedIn)?,
        };
        let tokens = match refresh_scoped(&self.http, &self.cfg, &refresh_token, &scopes.join(" ")).await {
            Ok(tokens) => tokens,
            // The Graph session may be perfectly fine; only this extra permission is missing.
            Err(Error::SessionExpired) => {
                return Err(Error::ConsentRequired(
                    "Sign out and sign in again to allow this. If it still fails, an administrator needs to approve the permission for your organisation.".into(),
                ));
            }
            Err(e) => return Err(e),
        };
        if let Some(rotated) = tokens.refresh_token.as_ref() {
            self.store.save(&self.store_key(), rotated)?;
            if let Some(current) = guard.as_mut() {
                current.refresh_token = Some(rotated.clone());
            }
        }
        Ok(tokens.access_token)
    }

    /// The signed-in user's tenant ID: from the ID token, or from the configuration when that
    /// names one tenant by ID. `None` until the first token has been issued.
    pub async fn tenant_id(&self) -> Option<String> {
        if let Some(tenant) = self.tokens.lock().await.as_ref().and_then(|t| t.tenant_id.clone()) {
            return Some(tenant);
        }
        is_guid(&self.cfg.tenant).then(|| self.cfg.tenant.clone())
    }

    /// Marks the access token as expired, so the next call renews it. Used after a 401.
    pub async fn invalidate(&self) {
        if let Some(tokens) = self.tokens.lock().await.as_mut() {
            tokens.expires_at = Instant::now();
        }
    }

    /// Puts tokens in place without a browser sign-in, for tests and for embedding.
    pub async fn restore(&self, tokens: Tokens) {
        *self.tokens.lock().await = Some(tokens);
    }

    pub async fn sign_out(&self) -> Result<()> {
        *self.tokens.lock().await = None;
        self.store.delete(&self.store_key())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLIENT: &str = "11111111-2222-3333-4444-555555555555";

    #[test]
    fn pkce_matches_rfc_7636_example() {
        let pkce = Pkce::from_verifier("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk".into());
        assert_eq!(pkce.challenge, "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
    }

    #[test]
    fn generated_verifier_is_long_and_url_safe() {
        let pkce = Pkce::generate();
        assert!(pkce.verifier.len() >= 43);
        assert!(pkce.verifier.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'));
        assert_ne!(Pkce::generate().verifier, pkce.verifier);
    }

    #[test]
    fn config_validates_ids() {
        assert!(AuthConfig::new(CLIENT, "organizations").is_ok());
        assert!(AuthConfig::new(CLIENT, "contoso.onmicrosoft.com").is_ok());
        assert!(AuthConfig::new(CLIENT, "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee").is_ok());
        assert!(AuthConfig::new("not-a-guid", "organizations").is_err());
        assert!(AuthConfig::new(CLIENT, "../evil").is_err());
        assert!(AuthConfig::new(CLIENT, "evil/path").is_err());
        assert!(AuthConfig::new(CLIENT, "").is_err());
    }

    #[test]
    fn authorize_url_has_pkce_and_scopes() {
        let cfg = AuthConfig::new(CLIENT, "organizations").unwrap();
        let url = authorize_url(&cfg, "http://localhost:5000", "st", "ch").unwrap();
        assert!(url.as_str().starts_with("https://login.microsoftonline.com/organizations/oauth2/v2.0/authorize?"));
        let pairs: Vec<(String, String)> = url.query_pairs().map(|(k, v)| (k.into(), v.into())).collect();
        let get = |k: &str| pairs.iter().find(|(key, _)| key == k).map(|(_, v)| v.as_str());
        assert_eq!(get("code_challenge_method"), Some("S256"));
        assert_eq!(get("code_challenge"), Some("ch"));
        assert_eq!(get("state"), Some("st"));
        assert_eq!(get("redirect_uri"), Some("http://localhost:5000"));
        assert!(get("scope").unwrap().contains("offline_access"));
    }

    #[test]
    fn extra_consent_is_asked_at_sign_in_only() {
        let mut cfg = AuthConfig::new(CLIENT, "organizations").unwrap();
        cfg.consent_scopes = vec!["https://other.example/Do.Things".into()];
        let url = authorize_url(&cfg, "http://localhost:5000", "st", "ch").unwrap();
        let scope = url.query_pairs().find(|(k, _)| k == "scope").map(|(_, v)| v.into_owned()).unwrap();
        assert!(scope.contains("Chat.ReadWrite"));
        assert!(scope.ends_with(" https://other.example/Do.Things"));
        // Token requests for Microsoft Graph never mix in another service's scopes.
        assert!(!cfg.scope().contains("other.example"));
    }

    #[test]
    fn tenant_is_read_from_the_id_token() {
        let claims = r#"{"tid":"aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee","oid":"x"}"#;
        let token = format!("e30.{}.sig", URL_SAFE_NO_PAD.encode(claims));
        assert_eq!(tenant_of(&token).as_deref(), Some("aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee"));
        assert_eq!(tenant_of("not-a-token"), None);
        let odd = format!("e30.{}.sig", URL_SAFE_NO_PAD.encode(r#"{"tid":"../../evil"}"#));
        assert_eq!(tenant_of(&odd), None);
    }

    #[test]
    fn redirect_parsing() {
        assert!(matches!(parse_redirect("/?code=abc&state=s1", "s1"), Outcome::Code(c) if c == "abc"));
        assert!(matches!(parse_redirect("/?code=abc&state=other", "s1"), Outcome::Ignored));
        assert!(matches!(parse_redirect("/?code=abc", "s1"), Outcome::Ignored));
        assert!(matches!(parse_redirect("/favicon.ico", "s1"), Outcome::Ignored));
        assert!(matches!(parse_redirect("/?error=access_denied&state=s1", "s1"), Outcome::Failed(Error::Auth(_))));
        assert!(matches!(
            parse_redirect("/?error=invalid_client&error_description=AADSTS65001%3A+consent&state=s1", "s1"),
            Outcome::Failed(Error::ConsentRequired(_))
        ));
    }

    #[tokio::test]
    async fn loopback_returns_code_and_ignores_strays() {
        let loopback = Loopback::bind().await.unwrap();
        let port = loopback.redirect_uri.rsplit(':').next().unwrap().to_string();
        let client = tokio::spawn(async move {
            for path in ["/favicon.ico", "/?code=wrong&state=nope", "/?code=the-code&state=good"] {
                let mut s = TcpStream::connect(("127.0.0.1", port.parse::<u16>().unwrap())).await.unwrap();
                s.write_all(format!("GET {path} HTTP/1.1\r\nHost: localhost\r\n\r\n").as_bytes()).await.unwrap();
                let mut reply = String::new();
                s.read_to_string(&mut reply).await.unwrap();
                assert!(reply.starts_with("HTTP/1.1"));
            }
        });
        let code = loopback.wait_for_code("good").await.unwrap();
        assert_eq!(code, "the-code");
        client.await.unwrap();
    }

    #[test]
    fn tokens_debug_hides_secrets() {
        let t = Tokens {
            access_token: "secret-a".into(),
            refresh_token: Some("secret-r".into()),
            expires_at: Instant::now(),
            tenant_id: None,
        };
        let shown = format!("{t:?}");
        assert!(!shown.contains("secret"));
    }
}
