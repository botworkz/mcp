use std::time::Duration;

use reqwest::header::HeaderMap;

use crate::error::GithubError;

/// The longest that a call waits by itself, all its waits together. Its caller waits with
/// it, so for more than this it is told how long, and can decide.
const MAX_WAIT: Duration = Duration::from_secs(60);

/// What a call still has of waits and of time for them.
#[derive(Debug)]
pub struct Patience {
    waits: u8,
    time: Duration,
}

impl Default for Patience {
    fn default() -> Self {
        Self {
            waits: 2,
            time: MAX_WAIT,
        }
    }
}

impl Patience {
    /// How long to wait before the call is made again, or the error for its caller if that is
    /// too long or was tried enough. If GitHub doesn't say how long, the call waits a second,
    /// and its caller is told a minute, which GitHub asks for then.
    pub fn wait(&mut self, asked: Option<Duration>) -> Result<Duration, GithubError> {
        let wait = asked.unwrap_or(Duration::from_secs(1));
        match (self.waits.checked_sub(1), self.time.checked_sub(wait)) {
            (Some(waits), Some(time)) => {
                *self = Self { waits, time };
                Ok(wait)
            }
            _ => Err(GithubError::RateLimited(
                asked.unwrap_or(MAX_WAIT).as_secs(),
            )),
        }
    }
}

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

    #[test]
    fn all_waits_together_have_a_limit() {
        let secs = |s| Some(Duration::from_secs(s));
        let mut patience = Patience::default();
        assert_eq!(patience.wait(secs(40)).ok(), secs(40));
        let more = patience.wait(secs(40));
        assert!(
            matches!(more, Err(GithubError::RateLimited(40))),
            "{more:?}"
        );
        assert_eq!(patience.wait(secs(20)).ok(), secs(20));
        let third = patience.wait(secs(0));
        assert!(
            matches!(third, Err(GithubError::RateLimited(0))),
            "{third:?}"
        );
        let unsaid = patience.wait(None);
        assert!(
            matches!(unsaid, Err(GithubError::RateLimited(60))),
            "{unsaid:?}"
        );
    }
}
