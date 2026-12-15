use serde::Deserialize;
use tauri::WebviewWindow;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Ready,
    InitializationFailed,
    HistoryRenderFailed,
    CopyFailed,
    ScriptError,
    UnhandledRejection,
}

#[derive(Debug, Deserialize)]
enum Script {
    #[serde(rename = "main.js")]
    Main,
    #[serde(rename = "welcome.js")]
    Welcome,
    #[serde(rename = "indicator.js")]
    Indicator,
    #[serde(rename = "diagnostics.js")]
    Diagnostics,
}

#[derive(Debug, Deserialize)]
enum Exception {
    #[serde(rename = "TypeError")]
    Type,
    #[serde(rename = "RangeError")]
    Range,
    #[serde(rename = "ReferenceError")]
    Reference,
    #[serde(rename = "SyntaxError")]
    Syntax,
}

// No free text crosses the webview diagnostic boundary.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Issue {
    kind: Kind,
    file: Option<Script>,
    line: Option<u32>,
    column: Option<u32>,
    exception: Option<Exception>,
}

#[tauri::command]
pub fn report_ui(window: WebviewWindow, issue: Issue) {
    let window = window.label();
    if !matches!(window, "main" | "indicator") { return; }
    let Issue { kind, file, line, column, exception } = issue;
    match kind {
        Kind::Ready => tracing::info!(event = "ui.ready", window),
        _ => tracing::error!(event = "ui.failed", window, ?kind, ?file, line, column, ?exception),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn webview_diagnostics_reject_arbitrary_strings() {
        for input in [
            r#"{"kind":"private"}"#,
            r#"{"kind":"script_error","file":"/home/private/main.js"}"#,
            r#"{"kind":"script_error","exception":"private"}"#,
            r#"{"kind":"script_error","message":"private"}"#,
        ] {
            assert!(serde_json::from_str::<Issue>(input).is_err());
        }
        assert!(serde_json::from_str::<Issue>(r#"{"kind":"script_error","file":"main.js","line":2,"exception":"TypeError"}"#).is_ok());
    }
}
