//! Calls. Microsoft's calling library places Teams calls as the signed-in user, but it wants an
//! Azure Communication Services (ACS) token, which is obtained by exchanging the user's Microsoft
//! Entra token. The exchange is authorised by the ACS resource's access key, so it happens in one
//! of two places:
//!
//! - here, with the key kept in the operating system's credential store (fine for one person
//!   using their own Azure resource);
//! - on a small server that holds the key (for a team), which Teams+ asks for the token.

use base64::{engine::general_purpose::STANDARD, Engine};
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use url::Url;

use crate::{Error, Result};

/// Delegated permissions of the "Azure Communication Services" API. Both are needed for the
/// exchange.
pub const CALL_SCOPES: &[&str] = &[
    "https://auth.msft.communication.azure.com/Teams.ManageCalls",
    "https://auth.msft.communication.azure.com/Teams.ManageChats",
];

const API_VERSION: &str = "2023-10-01";

/// What the calling library signs in with.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CallToken {
    pub token: String,
    /// When the token stops working, as the service wrote it (ISO 8601).
    #[serde(default)]
    pub expires_on: String,
}

/// An ACS resource endpoint such as `https://my-resource.communication.azure.com`.
pub fn parse_endpoint(endpoint: &str) -> Result<Url> {
    let refused = || {
        Error::Rejected(
            "The endpoint should look like https://your-resource.communication.azure.com (Azure portal, your Communication Services resource, Keys).".into(),
        )
    };
    let url = Url::parse(endpoint.trim()).map_err(|_| refused())?;
    let host = url.host_str().unwrap_or_default();
    let azure = host.ends_with(".communication.azure.com") || host.ends_with(".communication.azure.us");
    if url.scheme() != "https" || !azure || !matches!(url.path(), "" | "/") || url.query().is_some() {
        return Err(refused());
    }
    Ok(url)
}

/// A token server address. It must be `https`, except on this machine for development.
pub fn parse_token_url(address: &str) -> Result<Url> {
    let refused = || Error::Rejected("The token server address should start with https://.".into());
    let url = Url::parse(address.trim()).map_err(|_| refused())?;
    let local = matches!(url.host_str(), Some("localhost" | "127.0.0.1"));
    match url.scheme() {
        "https" => Ok(url),
        "http" if local => Ok(url),
        _ => Err(refused()),
    }
}

/// The access key as bytes. Azure shows it in base64.
pub fn parse_key(key: &str) -> Result<Vec<u8>> {
    let bytes = STANDARD
        .decode(key.trim())
        .map_err(|_| Error::Rejected("That does not look like an access key (it should be base64 text).".into()))?;
    if bytes.len() < 16 {
        return Err(Error::Rejected("That access key is too short.".into()));
    }
    Ok(bytes)
}

/// The two values the access-key scheme adds to a request: the body hash and the signature.
///
/// ```text
/// StringToSign = Verb + "\n" + PathAndQuery + "\n" + Date + ";" + Host + ";" + ContentHash
/// Signature    = Base64(HMAC-SHA256(StringToSign, key))
/// ```
fn sign(key: &[u8], verb: &str, path_and_query: &str, date: &str, host: &str, body: &[u8]) -> Result<(String, String)> {
    let content_hash = STANDARD.encode(Sha256::digest(body));
    let string_to_sign = format!("{verb}\n{path_and_query}\n{date};{host};{content_hash}");
    let mut mac =
        Hmac::<Sha256>::new_from_slice(key).map_err(|_| Error::Rejected("The access key could not be used.".into()))?;
    mac.update(string_to_sign.as_bytes());
    let signature = STANDARD.encode(mac.finalize().into_bytes());
    Ok((content_hash, signature))
}

#[derive(Deserialize)]
struct ServiceError {
    error: ServiceErrorBody,
}

#[derive(Deserialize)]
struct ServiceErrorBody {
    #[serde(default)]
    code: String,
    #[serde(default)]
    message: String,
}

async fn read_token(response: reqwest::Response, who: &str) -> Result<CallToken> {
    let status = response.status();
    let text = response.text().await?;
    if status.is_success() {
        return serde_json::from_str::<CallToken>(&text)
            .ok()
            .filter(|t| !t.token.is_empty())
            .ok_or_else(|| Error::Calling(format!("{who} answered without a token")));
    }
    let detail = match serde_json::from_str::<ServiceError>(&text) {
        Ok(e) => format!("{}: {}", e.error.code, e.error.message),
        Err(_) => text.chars().take(200).collect(),
    };
    Err(Error::Calling(format!("{who} answered {} ({})", status.as_u16(), detail.trim())))
}

/// Exchanges the user's Entra token directly with the ACS resource, signing with its key.
///
/// - `entra_token`: an access token for [`CALL_SCOPES`];
/// - `app_id`: the app registration's client ID (checked against the token's `appid`);
/// - `user_id`: the user's object ID (checked against the token's `oid`).
pub async fn exchange(
    http: &reqwest::Client,
    endpoint: &Url,
    key: &[u8],
    entra_token: &str,
    app_id: &str,
    user_id: &str,
) -> Result<CallToken> {
    let mut url = endpoint.clone();
    url.path_segments_mut()
        .map_err(|_| Error::InvalidId(endpoint.to_string()))?
        .pop_if_empty()
        .extend(["teamsUser", ":exchangeAccessToken"]);
    url.query_pairs_mut().append_pair("api-version", API_VERSION);

    let body = serde_json::to_vec(&json!({ "token": entra_token, "appId": app_id, "userId": user_id }))?;
    let host = match (url.host_str(), url.port()) {
        (Some(host), Some(port)) => format!("{host}:{port}"),
        (Some(host), None) => host.to_string(),
        (None, _) => return Err(Error::InvalidId(endpoint.to_string())),
    };
    let path_and_query = match url.query() {
        Some(query) => format!("{}?{query}", url.path()),
        None => url.path().to_string(),
    };
    let date = httpdate::fmt_http_date(std::time::SystemTime::now());
    let (content_hash, signature) = sign(key, "POST", &path_and_query, &date, &host, &body)?;

    let response = http
        .post(url)
        .header("x-ms-date", date)
        .header("x-ms-content-sha256", content_hash)
        .header(
            reqwest::header::AUTHORIZATION,
            format!("HMAC-SHA256 SignedHeaders=x-ms-date;host;x-ms-content-sha256&Signature={signature}"),
        )
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(body)
        .send()
        .await?;
    read_token(response, "Azure Communication Services").await
}

/// Asks a token server for the ACS token. The server receives the user's Entra token as a
/// bearer token, checks it, does the exchange with the key it holds, and answers
/// `{ "token": "...", "expiresOn": "..." }`.
pub async fn from_server(
    http: &reqwest::Client,
    token_url: &Url,
    entra_token: &str,
    user_id: &str,
) -> Result<CallToken> {
    let response =
        http.post(token_url.clone()).bearer_auth(entra_token).json(&json!({ "userId": user_id })).send().await?;
    read_token(response, "The token server").await
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::{
        matchers::{body_json, header, header_exists, method, path, query_param},
        Mock, MockServer, ResponseTemplate,
    };

    #[test]
    fn signature_matches_an_independent_implementation() {
        // Expected values computed with Python's hashlib and hmac for the same inputs.
        let key = STANDARD.decode("c2VjcmV0LWtleS1mb3ItdGVzdHMtb25seS0wMTIzNDU2Nzg5").unwrap();
        let (hash, signature) = sign(
            &key,
            "POST",
            "/teamsUser/:exchangeAccessToken?api-version=2023-10-01",
            "Fri, 18 Dec 2026 10:00:00 GMT",
            "contoso.communication.azure.com",
            br#"{"appId":"a","token":"t","userId":"u"}"#,
        )
        .unwrap();
        assert_eq!(hash, "H1loc3eHr7saO2IPAbMbUR3w/B/m7aB/otQtJWo3Go0=");
        assert_eq!(signature, "pqKEleecc4aAaINcEqXKx8i0PoNymUlVA8ECixjOQk0=");
    }

    #[test]
    fn endpoints_and_keys_are_checked() {
        assert!(parse_endpoint("https://contoso.communication.azure.com").is_ok());
        assert!(parse_endpoint(" https://contoso.communication.azure.com/ ").is_ok());
        assert!(parse_endpoint("http://contoso.communication.azure.com").is_err());
        assert!(parse_endpoint("https://communication.azure.com.evil.example").is_err());
        assert!(parse_endpoint("https://contoso.communication.azure.com/other/path").is_err());
        assert!(parse_endpoint("not an address").is_err());
        assert!(parse_token_url("https://calls.example.com/token").is_ok());
        assert!(parse_token_url("http://localhost:7071/token").is_ok());
        assert!(parse_token_url("http://calls.example.com/token").is_err());
        assert!(parse_key("c2VjcmV0LWtleS1mb3ItdGVzdHMtb25seS0wMTIzNDU2Nzg5").is_ok());
        assert!(parse_key("not base64!").is_err());
        assert!(parse_key("c2hvcnQ=").is_err());
    }

    #[tokio::test]
    async fn exchange_posts_a_signed_request() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/teamsUser/:exchangeAccessToken"))
            .and(query_param("api-version", "2023-10-01"))
            .and(header_exists("x-ms-date"))
            .and(header_exists("x-ms-content-sha256"))
            .and(header("content-type", "application/json"))
            .and(body_json(json!({ "token": "entra", "appId": "app", "userId": "user" })))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "token": "acs-token", "expiresOn": "2026-12-18T11:00:00.1234567+00:00"
            })))
            .expect(1)
            .mount(&server)
            .await;

        let endpoint = Url::parse(&server.uri()).unwrap();
        let token =
            exchange(&reqwest::Client::new(), &endpoint, b"0123456789abcdef", "entra", "app", "user").await.unwrap();
        assert_eq!(token.token, "acs-token");
        assert_eq!(token.expires_on, "2026-12-18T11:00:00.1234567+00:00");

        let request = &server.received_requests().await.unwrap()[0];
        let authorization = request.headers.get("authorization").unwrap().to_str().unwrap();
        assert!(authorization.starts_with("HMAC-SHA256 SignedHeaders=x-ms-date;host;x-ms-content-sha256&Signature="));
        // The signature covers exactly what was sent.
        let date = request.headers.get("x-ms-date").unwrap().to_str().unwrap();
        let host = request.headers.get("host").unwrap().to_str().unwrap();
        let (hash, signature) = sign(
            b"0123456789abcdef",
            "POST",
            "/teamsUser/:exchangeAccessToken?api-version=2023-10-01",
            date,
            host,
            &request.body,
        )
        .unwrap();
        assert_eq!(request.headers.get("x-ms-content-sha256").unwrap().to_str().unwrap(), hash);
        assert!(authorization.ends_with(&format!("Signature={signature}")));
    }

    #[tokio::test]
    async fn refusals_are_reported_with_the_service_message() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(401).set_body_json(json!({
                "error": { "code": "Unauthorized", "message": "Provided token is not valid." }
            })))
            .mount(&server)
            .await;
        let endpoint = Url::parse(&server.uri()).unwrap();
        let error = exchange(&reqwest::Client::new(), &endpoint, b"0123456789abcdef", "entra", "app", "user")
            .await
            .err()
            .unwrap();
        let shown = error.to_string();
        assert!(shown.contains("401") && shown.contains("Provided token is not valid"), "{shown}");
    }

    #[tokio::test]
    async fn token_server_gets_the_entra_token_as_bearer() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/token"))
            .and(header("authorization", "Bearer entra"))
            .and(body_json(json!({ "userId": "user" })))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "token": "acs-token", "expiresOn": "x" })))
            .expect(1)
            .mount(&server)
            .await;
        let url = Url::parse(&format!("{}/token", server.uri())).unwrap();
        let token = from_server(&reqwest::Client::new(), &url, "entra", "user").await.unwrap();
        assert_eq!(token.token, "acs-token");
    }
}
