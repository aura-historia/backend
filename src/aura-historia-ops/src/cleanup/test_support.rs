//! Log assertions shared by the backend-cleanup step tests.

use serde_json::{Map, Value};
use test_api::CapturedLogs;

/// A cause text no step may copy into its log events or report.
pub(super) const SENTINEL: &str = "SENTINEL_PAYLOAD_TOKEN_person@example.com";

/// The safe diagnostic fields of the one event named `event`.
pub(super) fn failure_diagnostic(logs: &CapturedLogs, event: &str) -> Value {
    let events = logs.events_where("event", event);
    assert_eq!(1, events.len(), "{event}");
    Value::Object(
        events[0]
            .iter()
            .filter(|(name, _)| {
                [
                    "stage",
                    "dependency",
                    "error_category",
                    "http_status",
                    "sqlstate",
                ]
                .contains(&name.as_str())
            })
            .map(|(name, value)| (name.clone(), value.clone()))
            .collect::<Map<_, _>>(),
    )
}
