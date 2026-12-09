//! Hygiene for post `props` that clients are allowed to write.
//!
//! `edit_history` is server-owned: it is derived from the real edit trail and
//! must never be accepted from a request body. Clients commonly round-trip the
//! props they fetched, so the key is removed silently instead of rejecting the
//! request.

use serde_json::Value;

/// Props key reserved for the server-maintained edit trail.
pub const EDIT_HISTORY_KEY: &str = "edit_history";

/// Remove server-owned keys from client-supplied props.
///
/// Only JSON objects can carry keys; other shapes are returned unchanged so
/// callers keep their existing validation behaviour.
pub fn sanitize_client_props(mut props: Value) -> Value {
    if let Some(object) = props.as_object_mut() {
        object.remove(EDIT_HISTORY_KEY);
    }
    props
}

/// Sanitize optional props in one step.
pub fn sanitize_optional_client_props(props: Option<Value>) -> Option<Value> {
    props.map(sanitize_client_props)
}

#[cfg(test)]
mod tests {
    use super::sanitize_client_props;
    use serde_json::json;

    #[test]
    fn strips_server_owned_edit_history_and_keeps_other_keys() {
        let sanitized = sanitize_client_props(json!({
            "edit_history": [{ "timestamp": 1, "message": "forged" }],
            "custom": "kept",
            "nested": { "edit_history": "untouched" }
        }));

        assert!(sanitized.get("edit_history").is_none());
        assert_eq!(sanitized["custom"], "kept");
        assert_eq!(sanitized["nested"]["edit_history"], "untouched");
    }

    #[test]
    fn leaves_non_object_props_unchanged() {
        assert_eq!(sanitize_client_props(json!([])), json!([]));
        assert_eq!(sanitize_client_props(json!("text")), json!("text"));
        assert_eq!(sanitize_client_props(json!(null)), json!(null));
    }
}
