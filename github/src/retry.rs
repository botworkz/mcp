use std::time::Duration;

use reqwest::header::HeaderMap;

/// The longest that a call waits by itself. Its caller waits with it, so for more
/// than this it is told how long, and can decide.
pub const MAX_WAIT: Duration = Duration::from_secs(60);

/// How long GitHub asks to wait, if it says.
pub fn retry_delay(headers: &HeaderMap) -> Option<Duration> {
    if let Some(retry_after) = headers.get("retry-after").and_then(|v| v.to_str().ok()) {
        if let Ok(secs) = retry_after.parse::<u64>() {
            return Some(Duration::from_secs(secs));
        }
    }

    if let Some(reset) = headers
        .get("x-ratelimit-reset")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok())
    {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?
            .as_secs();
        if reset > now {
            return Some(Duration::from_secs(reset - now));
        }
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_retry_after() {
        let mut headers = HeaderMap::new();
        headers.insert(
            "retry-after",
            "3".parse().expect("retry-after header parse"),
        );
        assert_eq!(retry_delay(&headers), Some(Duration::from_secs(3)));
    }
}
