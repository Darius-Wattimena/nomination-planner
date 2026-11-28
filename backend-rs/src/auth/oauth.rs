//! The osu! side of logging in: where to send the browser, asking osu! for the token and who logged in. Like Spring's
//! `ClientRegistration` of `LoginConfig`: client secret in the request body, scopes `identify public`, PKCE.

use std::borrow::Cow;
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use axum::http::HeaderMap;
use axum::http::header::{AUTHORIZATION, HOST};
use oauth2::basic::{BasicClient, BasicErrorResponseType, BasicTokenResponse};
use oauth2::{
    AuthType, AuthorizationCode, ClientId, ClientSecret, EndpointNotSet, EndpointSet, HttpRequest,
    HttpResponse, PkceCodeVerifier, RedirectUrl, RefreshToken, RequestTokenError, TokenUrl,
};

use super::AuthSettings;

/// How long osu! gets to answer during a login or a refresh
const TIMEOUT: Duration = Duration::from_secs(15);

/// The path osu! sends the browser back to, `{baseUrl}/login/oauth2/code/{registrationId}` of Spring
pub const CALLBACK_PATH: &str = "/login/oauth2/code/osu";

/// The scopes the planner asks for, its own actions only need `public`
const SCOPES: &str = "identify public";

type TokenClient =
    BasicClient<EndpointNotSet, EndpointNotSet, EndpointNotSet, EndpointNotSet, EndpointSet>;

/// Asking osu! for tokens and who logged in.
#[derive(Clone)]
pub struct OsuOAuth {
    client: TokenClient,
    http: reqwest::Client,
    client_id: String,
    osu_url: String,
    redirect_uri: String,
}

/// Refreshing a token didn't work
#[derive(Debug)]
pub enum RefreshError {
    /// osu! no longer accepts the login (`invalid_grant`, `invalid_token`), they have to log in again
    Refused,
    /// osu! couldn't be asked, or answered something else
    Unavailable(String),
}

impl OsuOAuth {
    pub fn new(settings: &AuthSettings) -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        let client = BasicClient::new(ClientId::new(settings.client_id.clone()))
            .set_client_secret(ClientSecret::new(settings.client_secret.clone()))
            .set_auth_type(AuthType::RequestBody)
            .set_token_uri(TokenUrl::new(format!("{}/oauth/token", settings.osu_url))?);

        // Like the other clients of the backend: rustls on ring. Installing it twice is fine.
        let _ = rustls::crypto::ring::default_provider().install_default();
        let http = reqwest::Client::builder()
            // A redirect is never followed, as oauth2 advises against SSRF
            .redirect(reqwest::redirect::Policy::none())
            .timeout(TIMEOUT)
            .build()?;

        Ok(Self {
            client,
            http,
            client_id: settings.client_id.clone(),
            osu_url: settings.osu_url.clone(),
            redirect_uri: settings.redirect_uri.trim().to_string(),
        })
    }

    /// Where osu! sends the browser back to: `osu.redirect-uri`, or the callback on the address the backend is reached on.
    /// osu! only accepts the address registered for the planner, so a made-up `Host` only makes the login fail.
    pub fn redirect_uri(&self, headers: &HeaderMap) -> String {
        if !self.redirect_uri.is_empty() {
            return self.redirect_uri.clone();
        }
        let host = headers
            .get(HOST)
            .and_then(|host| host.to_str().ok())
            .filter(|host| {
                !host.is_empty()
                    && host
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || b".-:[]".contains(&byte))
            })
            .unwrap_or("localhost");
        format!("http://{host}{CALLBACK_PATH}")
    }

    /// The page of osu! to log in on, with the query in the order and encoding Spring wrote it.
    pub fn authorize_url(&self, state: &str, code_challenge: &str, redirect_uri: &str) -> String {
        format!(
            "{}/oauth/authorize?response_type=code&client_id={}&scope={}&state={}&redirect_uri={}&code_challenge={}&code_challenge_method=S256",
            self.osu_url,
            encode(&self.client_id),
            encode(SCOPES),
            encode(state),
            encode(redirect_uri),
            encode(code_challenge),
        )
    }

    /// Trades the code osu! gave for the user's tokens
    pub async fn exchange_code(
        &self,
        code: &str,
        pkce_verifier: &str,
        redirect_uri: &str,
    ) -> Result<BasicTokenResponse, String> {
        let redirect_uri =
            RedirectUrl::new(redirect_uri.to_string()).map_err(|error| error.to_string())?;
        self.client
            .exchange_code(AuthorizationCode::new(code.to_string()))
            .set_pkce_verifier(PkceCodeVerifier::new(pkce_verifier.to_string()))
            .set_redirect_uri(Cow::Owned(redirect_uri))
            .request_async(&Http(&self.http))
            .await
            .map_err(|error| describe(&error))
    }

    /// A new access token for a refresh token
    pub async fn refresh(&self, refresh_token: &str) -> Result<BasicTokenResponse, RefreshError> {
        let refresh_token = RefreshToken::new(refresh_token.to_string());
        self.client
            .exchange_refresh_token(&refresh_token)
            .request_async(&Http(&self.http))
            .await
            .map_err(|error| match &error {
                RequestTokenError::ServerResponse(response)
                    if matches!(response.error(), BasicErrorResponseType::InvalidGrant)
                        || matches!(response.error(), BasicErrorResponseType::Extension(code) if code == "invalid_token") =>
                {
                    RefreshError::Refused
                }
                _ => RefreshError::Unavailable(describe(&error)),
            })
    }

    /// The osu! id of whoever the token belongs to, from `/api/v2/me` like Spring's `DefaultOAuth2UserService`
    pub async fn me(&self, access_token: &str) -> Result<String, String> {
        let response = self
            .http
            .get(format!("{}/api/v2/me", self.osu_url))
            .header(AUTHORIZATION, format!("Bearer {access_token}"))
            .send()
            .await
            .map_err(|error| format!("osu! can't be reached: {error}"))?;
        let status = response.status();
        let body = response.bytes().await.map_err(|error| error.to_string())?;
        if !status.is_success() {
            return Err(format!("osu! answered {status} to /me"));
        }
        let me: serde_json::Value = serde_json::from_slice(&body)
            .map_err(|error| format!("osu! answered something else than JSON: {error}"))?;
        match me.get("id") {
            Some(serde_json::Value::Number(id)) => Ok(id.to_string()),
            Some(serde_json::Value::String(id)) if !id.is_empty() => Ok(id.clone()),
            _ => Err("osu! did not tell who logged in".to_string()),
        }
    }
}

/// oauth2's requests sent with the backend's reqwest, which is newer than the one oauth2 brings along
struct Http<'a>(&'a reqwest::Client);

impl<'c> oauth2::AsyncHttpClient<'c> for Http<'_> {
    type Error = reqwest::Error;
    type Future = Pin<Box<dyn Future<Output = Result<HttpResponse, reqwest::Error>> + Send + 'c>>;

    fn call(&'c self, request: HttpRequest) -> Self::Future {
        Box::pin(send(self.0, request))
    }
}

async fn send(
    http: &reqwest::Client,
    request: HttpRequest,
) -> Result<HttpResponse, reqwest::Error> {
    let (parts, body) = request.into_parts();
    let response = http
        .request(parts.method, parts.uri.to_string())
        .headers(parts.headers)
        .body(body)
        .send()
        .await?;
    let mut answer = HttpResponse::new(Vec::new());
    *answer.status_mut() = response.status();
    *answer.headers_mut() = response.headers().clone();
    *answer.body_mut() = response.bytes().await?.to_vec();
    Ok(answer)
}

fn describe<E: std::error::Error, T: oauth2::ErrorResponse>(
    error: &RequestTokenError<E, T>,
) -> String {
    match error {
        RequestTokenError::ServerResponse(response) => format!("osu! refused: {response}"),
        RequestTokenError::Request(error) => format!("osu! can't be reached: {error}"),
        RequestTokenError::Parse(error, _) => {
            format!("osu! answered something unexpected: {error}")
        }
        RequestTokenError::Other(error) => format!("osu! answered something unexpected: {error}"),
    }
}

/// `LoginFlow.remember`: only a page of the website, never somewhere else. Also nothing that would break the `Location`.
pub fn page_to_return_to(return_to: Option<&str>) -> String {
    match return_to {
        Some(page)
            if page.starts_with('/')
                && !page.starts_with("//")
                && !page.contains('\\')
                && !page.chars().any(char::is_control) =>
        {
            page.to_string()
        }
        _ => "/".to_string(),
    }
}

/// Encodes a query value as Spring's `UriComponentsBuilder` did: what may be in a query stays, like `:` and `/`
fn encode(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~!$'()*,;:@/?".contains(&byte) {
            encoded.push(byte as char);
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_goes_back_to_a_page_of_the_website() {
        assert_eq!(page_to_return_to(Some("/planner")), "/planner");
        assert_eq!(
            page_to_return_to(Some("/beatmaps?page=2")),
            "/beatmaps?page=2"
        );
        assert_eq!(page_to_return_to(Some("//elsewhere.com")), "/");
        assert_eq!(page_to_return_to(Some("https://elsewhere")), "/");
        assert_eq!(page_to_return_to(Some("/\\elsewhere.com")), "/");
        assert_eq!(page_to_return_to(Some("/\r\nSet-Cookie: x")), "/");
        assert_eq!(page_to_return_to(Some("")), "/");
        assert_eq!(page_to_return_to(None), "/");
    }

    #[test]
    fn encodes_like_spring() {
        assert_eq!(encode("identify public"), "identify%20public");
        assert_eq!(
            encode("http://localhost:8080/login/oauth2/code/osu"),
            "http://localhost:8080/login/oauth2/code/osu"
        );
        assert_eq!(encode("a&b=c+d#"), "a%26b%3Dc%2Bd%23");
    }
}
