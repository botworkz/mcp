use std::fmt::Display;

use reqwest::Url;
use serde_json::Value;

use crate::error::GithubError;

/// One of GitHub's API calls: a method and a path, both part of the program.
///
/// `{}` in the path is one segment, whatever is in it: a `/`, `?` or `#` is encoded.
/// `{*}` is a path of several, such as a file's or a tag's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Route {
    pub method: &'static str,
    pub path: &'static str,
}

/// The calls of a part of the tools, as constants, and all of them as `ROUTES`.
///
/// ```
/// botwork_mcp_github::routes! {
///     PULL = GET "/repos/{}/{}/pulls/{}";
///     PULL_MERGE = PUT "/repos/{}/{}/pulls/{}/merge";
/// }
/// assert_eq!(ROUTES.len(), 2);
/// ```
#[macro_export]
macro_rules! routes {
    ($($name:ident = $method:ident $path:literal;)*) => {
        $(const $name: $crate::route::Route = $crate::route::Route {
            method: stringify!($method),
            path: $path,
        };)*
        /// Every call that these tools can make.
        pub const ROUTES: &[$crate::route::Route] = &[$($name),*];
    };
}

impl Route {
    pub fn call(self, values: &[&(dyn Display + Sync)]) -> Call {
        Call {
            route: self,
            values: values.iter().map(ToString::to_string).collect(),
            query: Vec::new(),
            cursor: None,
            body: None,
            accept: None,
            about: None,
            note: String::new(),
            only: None,
        }
    }
}

/// A route with the values that a caller gave for its placeholders.
///
/// The client takes nothing else as an address, so a value can't lead a tool to
/// another call than its own. No value may be empty, have a segment that is `.` or
/// `..`, or a control character: an address drops line breaks and tabs, which would
/// leave `..` of a `..\n`.
///
/// Only the route is logged: a value can name a private repository. A shared server's log also has
/// the repository and the numbers, and of the rest only what a tool notes.
#[derive(Debug, Clone)]
pub struct Call {
    pub(crate) route: Route,
    values: Vec<String>,
    pub(crate) query: Vec<(&'static str, String)>,
    pub(crate) cursor: Option<String>,
    pub(crate) body: Option<Value>,
    pub(crate) accept: Option<&'static str>,
    about: Option<String>,
    /// For the log of a shared server.
    pub(crate) note: String,
    pub(crate) only: Option<(Option<&'static str>, &'static [&'static str])>,
}

impl Call {
    /// A parameter, if it was given.
    pub fn query(mut self, name: &'static str, value: Option<impl ToString>) -> Self {
        self.query.extend(value.map(|v| (name, v.to_string())));
        self
    }

    /// How many to a page: at most 100, as GitHub has it.
    pub fn per_page(self, value: Option<u8>) -> Self {
        self.query("per_page", value.map(|v| v.clamp(1, 100)))
    }

    /// The page that an earlier one gave, in place of the query.
    pub fn cursor(mut self, cursor: Option<String>) -> Self {
        self.cursor = cursor;
        self
    }

    /// The body, without what wasn't given: GitHub takes a `null` for "make it empty",
    /// so closing an issue would have cleared its text.
    pub fn body(mut self, mut body: Value) -> Self {
        if let Value::Object(fields) = &mut body {
            fields.retain(|_, value| !value.is_null());
        }
        self.body = Some(body);
        self
    }

    /// Another form than JSON. The answer is then its text.
    pub fn accept(mut self, media_type: &'static str) -> Self {
        self.accept = Some(media_type);
        self
    }

    /// The fields of the answer that the tool gives, as `pick` has them, and no others.
    pub fn only(mut self, fields: &'static [&'static str]) -> Self {
        self.only = Some((None, fields));
        self
    }

    /// The same for an answer that has its list in one of its fields, as a search has its
    /// `items` beside their count: the others stay as they are.
    pub fn only_of(mut self, list: &'static str, fields: &'static [&'static str]) -> Self {
        self.only = Some((Some(list), fields));
        self
    }

    /// What the log needs besides the path's numbers to say what was changed. No text that is
    /// written, but such as a workflow's name.
    pub fn note(mut self, what: &str) -> Self {
        // Quoted, as it can have a line break in it.
        let what: String = what.chars().take(100).collect();
        self.note += &format!(" {what:?}");
        self
    }

    /// The repository that it is about, for the log, if the path doesn't say.
    pub fn about(mut self, owner: &str, repo: &str) -> Self {
        self.about = Some(format!("{owner}/{repo}"));
        self
    }

    pub(crate) fn repo(&self) -> Option<String> {
        let rest = self.route.path.strip_prefix("/repos/{}/{}");
        match (rest, &self.values[..]) {
            (Some(rest), [owner, repo, ..]) if rest.is_empty() || rest.starts_with('/') => {
                Some(format!("{owner}/{repo}"))
            }
            _ => self.about.clone(),
        }
    }

    /// Whether it changes nothing. A GraphQL query is a POST too.
    pub(crate) fn reads(&self) -> bool {
        let query = self.body.as_ref().and_then(|b| b["query"].as_str());
        self.route.method == "GET"
            || self.route.path == "/graphql" && query.is_some_and(|q| q.starts_with("query"))
    }

    /// Whether a value after the repository's has a colon in it.
    pub(crate) fn has_colon(&self) -> bool {
        self.values.iter().skip(2).any(|v| v.contains(':'))
    }

    /// Those of its values that are numbers: an issue's, a run's.
    pub(crate) fn numbers(&self) -> impl Iterator<Item = &str> {
        let number = |v: &&str| v.bytes().all(|b| b.is_ascii_digit());
        self.values
            .iter()
            .skip(2)
            .map(String::as_str)
            .filter(number)
    }

    pub(crate) fn url(&self, base: &Url) -> Result<Url, GithubError> {
        let mut segments = Vec::new();
        let mut values = self.values.iter();
        for part in self.route.path.trim_start_matches('/').split('/') {
            match part {
                "{}" => segments.push(self.next(&mut values)?),
                "{*}" => segments.extend(self.next(&mut values)?.split('/')),
                literal => segments.push(literal),
            }
        }
        if values.next().is_some() {
            return Err(self.bad("more values than placeholders"));
        }
        if segments
            .iter()
            .any(|s| matches!(*s, "" | "." | "..") || s.contains(char::is_control))
        {
            return Err(
                self.bad("a value has an empty, `.` or `..` segment, or a control character")
            );
        }

        let mut url = base.clone();
        let count = |url: &Url| {
            url.path_segments()
                .map_or(0, |all| all.filter(|s| !s.is_empty()).count())
        };
        let expected = count(&url) + segments.len();
        url.path_segments_mut()
            .map_err(|()| self.bad("the API's base address can't have a path"))?
            .pop_if_empty()
            .extend(segments);
        // Whatever the address made of the values, each is still one segment.
        if count(&url) != expected {
            return Err(self.bad("a value changes the address"));
        }
        Ok(url)
    }

    fn next<'a>(&self, values: &mut std::slice::Iter<'a, String>) -> Result<&'a str, GithubError> {
        values
            .next()
            .map(String::as_str)
            .ok_or_else(|| self.bad("fewer values than placeholders"))
    }

    fn bad(&self, why: &str) -> GithubError {
        GithubError::Input(format!("{}: {why}", self.route.path))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &str = "/repos/{}/{}/contents/{*}";

    fn route(path: &'static str) -> Route {
        Route {
            method: "GET",
            path,
        }
    }

    fn path(
        template: &'static str,
        values: &[&(dyn Display + Sync)],
    ) -> Result<String, GithubError> {
        let base = Url::parse("https://api.github.com").expect("base");
        route(template)
            .call(values)
            .url(&base)
            .map(|url| url.as_str().replace("https://api.github.com", ""))
    }

    #[test]
    fn fills_the_template() {
        assert_eq!(path("/user", &[]).expect("path"), "/user");
        assert_eq!(
            path("/repos/{}/{}/pulls/{}/merge", &[&"o", &"r", &5]).expect("path"),
            "/repos/o/r/pulls/5/merge"
        );
        assert_eq!(
            path(FILE, &[&"o", &"r", &"docs/a b.md"]).expect("path"),
            "/repos/o/r/contents/docs/a%20b.md"
        );
    }

    #[test]
    fn keeps_a_base_address_with_a_path() {
        for base in ["https://ghe.test/api/v3", "https://ghe.test/api/v3/"] {
            let url = route("/user")
                .call(&[])
                .url(&Url::parse(base).expect("base"))
                .expect("url");
            assert_eq!(url.as_str(), "https://ghe.test/api/v3/user");
        }
    }

    #[test]
    fn a_value_stays_in_its_segment() {
        for (value, encoded) in [
            ("a/b", "a%2Fb"),
            ("a?b=c", "a%3Fb=c"),
            ("a#b", "a%23b"),
            ("a\\b", "a%5Cb"),
            ("%2e%2e", "%252e%252e"),
        ] {
            assert_eq!(
                path("/repos/{}/{}/labels/{}", &[&"o", &"r", &value]).expect("path"),
                format!("/repos/o/r/labels/{encoded}"),
                "{value:?}"
            );
        }
    }

    #[test]
    fn refuses_to_leave_the_template() {
        for value in [
            "../pulls/5/merge",
            "a/../../b",
            "..",
            ".",
            "a/./b",
            "",
            "/a",
            "a//b",
            "..\n/x",
            ".\t./x",
            "a\r",
        ] {
            assert!(path(FILE, &[&"o", &"r", &value]).is_err(), "{value:?}");
        }
        for value in ["..", ".", "", "..\n", "\t.."] {
            assert!(path(FILE, &[&value, &"r", &"f"]).is_err(), "{value:?}");
        }
    }

    #[test]
    fn refuses_a_wrong_number_of_values() {
        assert!(path(FILE, &[&"o", &"r"]).is_err());
        assert!(path("/user", &[&"o"]).is_err());
    }

    #[test]
    fn a_body_leaves_out_what_was_not_given() {
        let call = route("/user")
            .call(&[])
            .body(serde_json::json!({"state": "closed", "body": null, "labels": []}));
        assert_eq!(
            call.body,
            Some(serde_json::json!({"state": "closed", "labels": []}))
        );
    }

    #[test]
    fn a_page_has_at_most_100() {
        let call = route("/user").call(&[]).per_page(Some(200)).per_page(None);
        assert_eq!(call.query, [("per_page", "100".to_string())]);
    }
}
