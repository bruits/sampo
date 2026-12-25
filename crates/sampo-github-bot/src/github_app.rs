use crate::error::{BotError, Result};
use jsonwebtoken::{Algorithm, EncodingKey, Header, encode};
use reqwest::blocking::{Client, RequestBuilder};
use sampo_core::{Forge, ForgeClient, ForgeKind, Token};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const TIMEOUT: Duration = Duration::from_secs(30);

/// A GitHub App, which gets a token for each repository it is installed on.
pub struct GitHubApp {
    id: u64,
    private_key: EncodingKey,
    /// Without a trailing slash.
    api_url: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct Claims {
    iat: u64,
    exp: u64,
    iss: String,
}

impl GitHubApp {
    /// Takes the ID of the app and its private key in PEM format, as GitHub gives them.
    pub fn new(id: &str, private_key: &str) -> Result<Self> {
        let id = id
            .parse()
            .map_err(|_| BotError::Config("GITHUB_APP_ID is not a number".into()))?;
        let private_key = EncodingKey::from_rsa_pem(private_key.as_bytes()).map_err(|_| {
            BotError::Config("GITHUB_PRIVATE_KEY is not an RSA key in PEM format".into())
        })?;
        // Only signing reaches jsonwebtoken's crypto backend, so sign once to fail at start-up
        // when the binary was built with none or two of them.
        create_jwt(id, &private_key).map_err(|error| {
            BotError::Config(format!("GITHUB_PRIVATE_KEY cannot sign a token: {error}"))
        })?;
        Ok(Self {
            id,
            private_key,
            api_url: "https://api.github.com".into(),
        })
    }

    #[cfg(test)]
    pub fn with_api_url(self, api_url: &str) -> Self {
        Self {
            api_url: api_url.into(),
            ..self
        }
    }

    /// A client for `repository`, `owner/repo` on GitHub, with a token of the installation there.
    pub fn client(&self, repository: &str) -> Result<ForgeClient> {
        let forge = Forge {
            api_url: self.api_url.clone(),
            ..Forge::new(ForgeKind::GitHub, "https://github.com", repository)
                .ok_or(BotError::Repository)?
        };
        let jwt = create_jwt(self.id, &self.private_key)?;
        let http = Client::builder().timeout(TIMEOUT).build()?;

        let url = format!("{}/repos/{repository}/installation", self.api_url);
        let installation = answer(http.get(url), &jwt, "get the installation of the app")?;
        let (installation_id, bot_login) = parse_installation(&installation)?;

        let url = format!(
            "{}/app/installations/{installation_id}/access_tokens",
            self.api_url
        );
        let answer = answer(http.post(url), &jwt, "get a token of the installation")?;
        let token = answer["token"]
            .as_str()
            .ok_or_else(|| BotError::Internal("Installation token not found".into()))?;
        let token = Token::Access(token.to_string());
        Ok(ForgeClient::new(forge, Some(token)).acting_as(&bot_login))
    }
}

/// Sends `request` as the app itself. `action` completes "failed to …".
fn answer(request: RequestBuilder, jwt: &str, action: &str) -> Result<Value> {
    let response = request
        .bearer_auth(jwt)
        .header("Accept", "application/vnd.github.v3+json")
        .header("User-Agent", "sampo-github-bot/1.0")
        .send()?;
    let status = response.status();
    if !status.is_success() {
        return Err(BotError::Internal(format!("failed to {action}: {status}")));
    }
    Ok(response.json()?)
}

/// Reads an installation's ID and the bot's login: GitHub attributes what an app writes
/// to an account named after the app's slug.
fn parse_installation(installation: &Value) -> Result<(u64, String)> {
    let id = installation["id"]
        .as_u64()
        .ok_or_else(|| BotError::Internal("Installation ID not found".into()))?;
    let app_slug = installation["app_slug"]
        .as_str()
        .ok_or_else(|| BotError::Internal("Installation app slug not found".into()))?;
    Ok((id, format!("{app_slug}[bot]")))
}

fn create_jwt(app_id: u64, private_key: &EncodingKey) -> Result<String> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("SystemTime before UNIX_EPOCH")
        .as_secs();

    let claims = Claims {
        iat: now - 60,        // issued 60 seconds ago
        exp: now + (10 * 60), // expires in 10 minutes
        iss: app_id.to_string(),
    };

    let mut header = Header::new(Algorithm::RS256);
    header.typ = Some("JWT".to_string());

    Ok(encode(&header, &claims, private_key)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installation_gives_its_id_and_the_bot_login() {
        // Trimmed from GitHub's sample response for a repository installation
        let installation = serde_json::json!({
            "id": 1,
            "account": { "login": "octocat", "type": "User" },
            "app_id": 1,
            "app_slug": "sampo-s-bot",
            "target_type": "User"
        });
        let (id, bot_login) = parse_installation(&installation).unwrap();
        assert_eq!(id, 1);
        assert_eq!(bot_login, "sampo-s-bot[bot]");
        assert!(parse_installation(&serde_json::json!({ "id": 1 })).is_err());
    }

    #[test]
    fn create_jwt_signs_with_a_github_app_key() {
        // A throwaway PKCS#1 key, the format GitHub issues for App private keys
        let key = EncodingKey::from_rsa_pem(include_bytes!("test_app_key.pem")).unwrap();
        let jwt = create_jwt(42, &key).unwrap();

        let header = jsonwebtoken::decode_header(&jwt).unwrap();
        assert_eq!(header.alg, Algorithm::RS256);
        assert_eq!(jwt.split('.').count(), 3);
    }
}
