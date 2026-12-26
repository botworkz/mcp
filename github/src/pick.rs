//! The part of GitHub's answer that a tool gives. GitHub's whole object for an issue has
//! tens of kilobytes, mostly addresses that nobody asked for.

use serde_json::{Map, Value};

/// Only these fields, each a path with `.` between its names, such as `user.login`. The
/// answer keeps its form: a list stays a list, of each member's fields, and an object
/// inside stays inside. What GitHub didn't give isn't there, and its `null` stays one.
pub fn pick(value: Value, fields: &[&str]) -> Value {
    match value {
        Value::Array(all) => all.into_iter().map(|one| pick(one, fields)).collect(),
        Value::Object(mut had) => {
            let mut kept = Map::new();
            for field in fields {
                let (name, rest) = field.split_once('.').unwrap_or((field, ""));
                if kept.contains_key(name) {
                    continue;
                }
                // All that is wanted of this name, which may be several of its fields.
                let inside: Vec<&str> = fields
                    .iter()
                    .filter_map(|f| f.strip_prefix(name)?.strip_prefix('.'))
                    .collect();
                let Some(value) = had.remove(name) else {
                    continue;
                };
                let whole = rest.is_empty() || fields.contains(&name);
                kept.insert(
                    name.to_string(),
                    if whole { value } else { pick(value, &inside) },
                );
            }
            Value::Object(kept)
        }
        other => other,
    }
}

/// The same of the list that the answer has in one of its fields, if it is said which.
pub fn pick_of(mut value: Value, list: Option<&str>, fields: &[&str]) -> Value {
    match list.map(|list| value.get_mut(list)) {
        None => pick(value, fields),
        Some(None) => value,
        Some(Some(inside)) => {
            *inside = pick(inside.take(), fields);
            value
        }
    }
}

/// What a list says of an issue, or of a pull request among issues: `pull_request` is there
/// only for one, and a search needs `html_url` for the repository.
pub const ISSUE: &[&str] = &[
    "number",
    "title",
    "state",
    "state_reason",
    "draft",
    "user.login",
    "labels.name",
    "assignees.login",
    "milestone.title",
    "comments",
    "created_at",
    "updated_at",
    "closed_at",
    "pull_request.merged_at",
    "html_url",
];
/// A comment on an issue or a pull request.
pub const COMMENT: &[&str] = &[
    "id",
    "user.login",
    "author_association",
    "body",
    "created_at",
    "updated_at",
];
/// A check run. Nothing reads one alone, so what it wrote stays whole.
pub const CHECK_RUN: &[&str] = &[
    "id",
    "name",
    "status",
    "conclusion",
    "started_at",
    "completed_at",
    "external_id",
    "head_sha",
    "details_url",
    "app.slug",
    "output",
    "pull_requests.number",
];

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn keeps_the_fields_and_the_form() {
        let issue = json!({
            "number": 5,
            "body": "long",
            "user": {"login": "u", "avatar_url": "a", "id": 1},
            "labels": [{"name": "bug", "url": "x"}, {"name": "ci", "url": "y"}],
            "milestone": null,
            "closed_at": null,
        });
        let fields = [
            "number",
            "user.login",
            "user.id",
            "labels.name",
            "milestone.title",
            "gone",
        ];
        let short = json!({
            "number": 5,
            "user": {"login": "u", "id": 1},
            "labels": [{"name": "bug"}, {"name": "ci"}],
            "milestone": null,
        });
        assert_eq!(pick(issue.clone(), &fields), short);
        assert_eq!(
            pick(json!([issue.clone(), issue]), &fields),
            json!([short, short])
        );
    }

    #[test]
    fn a_list_in_a_field_is_picked_there() {
        let found = json!({"total_count": 1, "items": [{"number": 5, "body": "long"}]});
        assert_eq!(
            pick_of(found.clone(), Some("items"), &["number"]),
            json!({"total_count": 1, "items": [{"number": 5}]})
        );
        assert_eq!(pick_of(found.clone(), Some("runs"), &["number"]), found);
        assert_eq!(
            pick_of(json!([{"a": 1, "b": 2}]), None, &["a"]),
            json!([{"a": 1}])
        );
    }

    #[test]
    fn a_whole_field_is_whole() {
        let had = json!({"a": {"b": 1, "c": 2}, "d": 3});
        assert_eq!(
            pick(had.clone(), &["a.b", "a"]),
            json!({"a": {"b": 1, "c": 2}})
        );
        assert_eq!(pick(had, &["ab"]), json!({}));
        assert_eq!(pick(json!("text"), &["a"]), json!("text"));
    }
}
