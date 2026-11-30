//! Fixtures shared by the core integration tests.

pub fn task(value: serde_json::Value) -> asana_api::Task {
    serde_json::from_value(value).expect("task fixture")
}
