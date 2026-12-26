use rmcp::handler::server::wrapper::Json;
use serde::Serialize;
use serde_json::Value;

/// What every tool answers with: GitHub's own answer, or the fields of it that the tool is
/// for, and the next page, if there is one.
#[derive(Debug, Clone, Serialize, schemars::JsonSchema)]
pub struct ToolOutput {
    pub data: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    /// How many calls GitHub takes from this login until the hour is over
    #[serde(skip_serializing_if = "Option::is_none")]
    pub calls_left: Option<u64>,
}

pub type ToolResult = Result<Json<ToolOutput>, String>;

impl From<Value> for ToolOutput {
    fn from(data: Value) -> Self {
        Self {
            data,
            cursor: None,
            calls_left: None,
        }
    }
}
