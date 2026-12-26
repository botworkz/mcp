use thiserror::Error;

#[derive(Debug, Error)]
pub enum GithubError {
    #[error("http error: {0}")]
    Http(#[from] reqwest::Error),
    #[error("request failed ({status}): {message}")]
    Api { status: u16, message: String },
    #[error("bad input: {0}")]
    Input(String),
    /// By our own rules, before GitHub was asked.
    #[error("refused: {0}")]
    Refused(&'static str),
    #[error("rate limited by GitHub: try again in {0} seconds")]
    RateLimited(u64),
}

impl GithubError {
    pub fn from_status(status: reqwest::StatusCode, body: &str) -> Self {
        let tail: String = body
            .chars()
            .rev()
            .take(512)
            .collect::<String>()
            .chars()
            .rev()
            .collect();
        Self::Api {
            status: status.as_u16(),
            message: tail,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caps_error_tail() {
        let body = "x".repeat(1000);
        let err = GithubError::from_status(reqwest::StatusCode::BAD_REQUEST, &body);
        let text = err.to_string();
        assert!(text.len() < 700);
    }
}
