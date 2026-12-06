use crate::errors::{Result, SampoError};
use reqwest::StatusCode;
use reqwest::blocking::{Client, Response};
use reqwest::header::RETRY_AFTER;
use std::sync::{Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

pub(super) fn http_client() -> reqwest::Result<Client> {
    Client::builder()
        .timeout(Duration::from_secs(10))
        .user_agent(crate::USER_AGENT)
        .build()
}

/// A registry as its error messages name it, with the delay kept between two requests.
pub(super) struct Registry {
    label: &'static str,
    min_interval: Duration,
    last_call: Mutex<Option<Instant>>,
}

impl Registry {
    pub(super) const fn new(label: &'static str, min_interval: Duration) -> Self {
        Self {
            label,
            min_interval,
            last_call: Mutex::new(None),
        }
    }

    pub(super) fn client(&self) -> Result<Client> {
        http_client().map_err(|e| {
            SampoError::Publish(format!(
                "failed to build HTTP client for {}: {}",
                self.label, e
            ))
        })
    }

    pub(super) fn throttle(&self) {
        // The guarded instant stays valid even if a holder panicked.
        let mut last_call = self
            .last_call
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let now = Instant::now();
        if let Some(previous) = *last_call {
            let elapsed = now.saturating_duration_since(previous);
            if elapsed < self.min_interval {
                thread::sleep(self.min_interval - elapsed);
            }
        }
        *last_call = Some(now);
    }

    /// The error for a response whose status says neither that the version exists nor that
    /// it does not.
    pub(super) fn status_error(&self, response: Response, name: &str, version: &str) -> SampoError {
        let status = response.status();
        if status == StatusCode::TOO_MANY_REQUESTS {
            let retry_after = response
                .headers()
                .get(RETRY_AFTER)
                .and_then(|value| value.to_str().ok())
                .map(|value| format!(" Retry-After: {}", value))
                .unwrap_or_default();
            return SampoError::Publish(format!(
                "{} registry returned 429 Too Many Requests for '{}@{}'.{}",
                self.label, name, version, retry_after
            ));
        }

        let body = response.text().unwrap_or_default();
        let snippet: String = body.trim().chars().take(300).collect();
        let snippet = snippet.split_whitespace().collect::<Vec<_>>().join(" ");
        let body_part = if snippet.is_empty() {
            String::new()
        } else {
            format!(" body=\"{}\"", snippet)
        };
        SampoError::Publish(format!(
            "{} registry returned {} for '{}@{}'{}",
            self.label, status, name, version, body_part
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    fn serve_once(status_line: &str, headers: &str, body: &str) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let response = format!(
            "HTTP/1.1 {status_line}\r\n{headers}content-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        );
        thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            // Answering while the request is still unread can reset the connection before
            // the client reads the status.
            let mut request = Vec::new();
            let mut buffer = [0u8; 1024];
            while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                match stream.read(&mut buffer) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => request.extend_from_slice(&buffer[..n]),
                }
            }
            let _ = stream.write_all(response.as_bytes());
        });
        url
    }

    fn status_error(status_line: &str, headers: &str, body: &str) -> String {
        let registry = Registry::new("Hex", Duration::ZERO);
        let url = serve_once(status_line, headers, body);
        let response = registry.client().unwrap().get(url).send().unwrap();
        match registry.status_error(response, "pkg", "1.2.3") {
            SampoError::Publish(message) => message,
            other => panic!("expected a publish error, got {other:?}"),
        }
    }

    #[test]
    fn a_429_gives_the_retry_after_header_when_there_is_one() {
        assert_eq!(
            status_error("429 Too Many Requests", "retry-after: 30\r\n", ""),
            "Hex registry returned 429 Too Many Requests for 'pkg@1.2.3'. Retry-After: 30"
        );
        assert_eq!(
            status_error("429 Too Many Requests", "", "slow down"),
            "Hex registry returned 429 Too Many Requests for 'pkg@1.2.3'."
        );
    }

    #[test]
    fn another_status_gives_the_body_on_one_line() {
        assert_eq!(
            status_error("503 Service Unavailable", "", "  upstream\n  timed out \n"),
            "Hex registry returned 503 Service Unavailable for 'pkg@1.2.3' \
             body=\"upstream timed out\""
        );
        assert_eq!(
            status_error("500 Internal Server Error", "", ""),
            "Hex registry returned 500 Internal Server Error for 'pkg@1.2.3'"
        );
    }

    #[test]
    fn a_long_body_is_cut_to_300_characters() {
        assert_eq!(
            status_error("502 Bad Gateway", "", &"x".repeat(400)),
            format!(
                "Hex registry returned 502 Bad Gateway for 'pkg@1.2.3' body=\"{}\"",
                "x".repeat(300)
            )
        );
    }

    #[test]
    fn throttle_keeps_the_delay_between_two_calls() {
        let registry = Registry::new("Test", Duration::from_millis(50));
        let start = Instant::now();
        registry.throttle();
        registry.throttle();
        assert!(start.elapsed() >= Duration::from_millis(50));
    }
}
