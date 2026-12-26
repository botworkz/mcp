use reqwest::{header::HeaderMap, Url};

use crate::error::GithubError;

/// The next page, as its query alone. GitHub gives a whole address, but a caller
/// sends the cursor back, so an address in it would choose where the token goes.
pub fn next_cursor(headers: &HeaderMap) -> Option<String> {
    let link = headers.get("link")?.to_str().ok()?;
    let next = link.split(',').map(str::trim).find_map(|part| {
        let (address, rest) = part.strip_prefix('<')?.split_once('>')?;
        rest.contains("rel=\"next\"").then_some(address)
    })?;
    Url::parse(next).ok()?.query().map(str::to_string)
}

/// Puts the page's query on the address of the call it is for, whose host and path stay. Any
/// query will do: a caller who writes one asks for no more than the call's own names allow.
pub fn apply_cursor(url: &mut Url, cursor: &str) -> Result<(), GithubError> {
    if cursor.contains("://") || !cursor.contains('=') {
        return Err(GithubError::Input(
            "cursor: a query such as page=2, as an earlier page gave it".to_string(),
        ));
    }
    url.set_query(Some(cursor));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gives_the_next_pages_query() {
        let mut headers = HeaderMap::new();
        headers.insert(
            "link",
            "<https://api.github.com/x?per_page=1&page=2>; rel=\"next\", <https://api.github.com/x?page=4>; rel=\"last\""
                .parse()
                .expect("valid link header"),
        );
        assert_eq!(next_cursor(&headers).as_deref(), Some("per_page=1&page=2"));
    }

    #[test]
    fn the_last_page_gives_none() {
        let mut headers = HeaderMap::new();
        headers.insert(
            "link",
            "<https://api.github.com/x?page=1>; rel=\"prev\""
                .parse()
                .expect("valid link header"),
        );
        assert_eq!(next_cursor(&headers), None);
    }

    #[test]
    fn a_cursor_changes_only_the_query() {
        let mut url = Url::parse("https://api.github.com/x?per_page=1").expect("url");
        apply_cursor(&mut url, "page=2#y").expect("cursor");
        assert_eq!(url.as_str(), "https://api.github.com/x?page=2%23y");
        for cursor in ["https://example.invalid/x?page=2", "", "x"] {
            assert!(apply_cursor(&mut url, cursor).is_err(), "{cursor:?}");
        }
    }
}
