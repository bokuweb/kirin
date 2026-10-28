use serde_json::Value;

// Leave space for typed envelopes inside durable checkpoints under serde's limit.
pub(crate) const MAX_JSON_DEPTH: usize = 64;

pub(crate) fn bounded_json_depth(value: &Value) -> bool {
    bounded_json_depth_at(value, 0)
}

// Bindings account for the path to the inserted subtree, not just its own depth.
// Recursion stops after 65 frames and allocates no width-proportional stack.
pub(crate) fn bounded_json_depth_at(value: &Value, depth: usize) -> bool {
    depth <= MAX_JSON_DEPTH
        && match value {
            Value::Array(items) => items.iter().all(|v| bounded_json_depth_at(v, depth + 1)),
            Value::Object(items) => items.values().all(|v| bounded_json_depth_at(v, depth + 1)),
            _ => true,
        }
}
