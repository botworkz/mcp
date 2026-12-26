use anyhow::Context;
use secrecy::{ExposeSecret, SecretString};

/// The login: GITHUB_TOKEN, or what is in the file that GITHUB_TOKEN_FILE names, so that it is
/// in no environment. A file that is named has to have one.
pub(crate) fn token(var: impl Fn(&str) -> Option<String>) -> anyhow::Result<Option<SecretString>> {
    let set = |name| var(name).filter(|v| !v.trim().is_empty());
    let token = match (set("GITHUB_TOKEN"), set("GITHUB_TOKEN_FILE")) {
        (Some(_), Some(_)) => {
            anyhow::bail!("GITHUB_TOKEN and GITHUB_TOKEN_FILE: one of them, not both")
        }
        (token, None) => token,
        (None, Some(path)) => {
            let text = std::fs::read_to_string(&path)
                .with_context(|| format!("GITHUB_TOKEN_FILE={path}"))?;
            anyhow::ensure!(
                !text.trim().is_empty(),
                "GITHUB_TOKEN_FILE={path}: it is empty"
            );
            Some(text)
        }
    };
    Ok(token.map(|t| SecretString::new(t.trim().into())))
}

#[derive(Debug, Clone)]
pub struct Auth {
    token: Option<SecretString>,
}

impl Auth {
    pub fn from_vars(required: bool, var: impl Fn(&str) -> Option<String>) -> anyhow::Result<Self> {
        let token = token(var)?;
        if required && token.is_none() {
            anyhow::bail!("GITHUB_SHARED wants a login: GITHUB_TOKEN or GITHUB_TOKEN_FILE")
        }
        Ok(Self { token })
    }

    pub fn token(&self) -> Option<&SecretString> {
        self.token.as_ref()
    }

    /// The text without the login, nor the first part of it that a cut left before its `…`.
    pub fn redact(&self, text: &str) -> String {
        let Some(token) = &self.token else {
            return text.to_string();
        };
        let token = token.expose_secret();
        let whole = text.replace(token, "[REDACTED]");
        if !whole.contains('…') {
            return whole;
        }
        // The longest first, as each has the shorter ones in it. Fewer than 8 say nothing.
        let parts = (8..token.len()).rev().filter_map(|n| token.get(..n));
        parts.fold(whole, |text, part| {
            text.replace(&format!("{part}…"), "[REDACTED]…")
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_token() {
        let auth = Auth {
            token: Some(SecretString::new("abc123".to_string().into_boxed_str())),
        };
        assert_eq!(auth.redact("token=abc123"), "token=[REDACTED]");
    }

    #[test]
    fn redacts_what_a_cut_left_of_the_token() {
        let token = "ghp_0123456789";
        let auth = Auth {
            token: Some(SecretString::new(token.into())),
        };
        for n in 8..=token.len() {
            let text = format!("a {}…\nb", &token[..n]);
            assert_eq!(auth.redact(&text), "a [REDACTED]…\nb");
        }
        assert_eq!(auth.redact("ghp_…"), "ghp_…");
    }

    #[test]
    fn a_login_from_the_environment_or_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = |name: &str, text: &str| {
            let path = dir.path().join(name);
            std::fs::write(&path, text).unwrap();
            path.to_str().unwrap().to_string()
        };
        let (kept, empty) = (file("token", "from-a-file\n"), file("empty", "\n"));
        let gone = format!("{kept}-gone");
        let ask = |env: &str, path: &str| {
            token(|name| match name {
                "GITHUB_TOKEN" => Some(env.to_string()),
                _ => Some(path.to_string()),
            })
            .map(|t| t.map(|t| t.expose_secret().to_string()))
            .map_err(|e| format!("{e:#}"))
        };
        assert_eq!(ask("", ""), Ok(None));
        assert_eq!(ask("said", ""), Ok(Some("said".to_string())));
        assert_eq!(ask("", &kept), Ok(Some("from-a-file".to_string())));
        assert!(ask("said", &kept).unwrap_err().contains("not both"));
        assert!(ask("", &empty).unwrap_err().ends_with("it is empty"));
        assert!(ask("", &gone).unwrap_err().contains("No such file"));
    }
}
