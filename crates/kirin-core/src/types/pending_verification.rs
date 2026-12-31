use super::{
    PendingVerification, PendingVerificationData, Verification, bindings_satisfy,
    tool_result::present_json,
};
use serde::{Deserialize, Deserializer, Serialize, Serializer, ser::SerializeStruct};
use serde_json::Value;

impl PendingVerification {
    // Check pointers without copying their targets or retaining all expanded
    // assertions across a read. A JSON null is an available value.
    pub(crate) fn expected_bindings_available(&self) -> bool {
        self.verification.expected.values().all(|template| {
            bindings_satisfy(template, &|key, pointer| {
                let source = match key {
                    "$args" => Some(&self.arguments),
                    "$result" => self.result.as_ref(),
                    _ => None,
                };
                source.and_then(|value| value.pointer(pointer)).is_some()
            })
        })
    }
}

// Legacy checkpoints wrote null for missing receipts. Tag only explicit nulls
// outside the receipt so every JSON object remains a valid tool value.
impl Serialize for PendingVerificationData {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let explicit_null = matches!(self.result, Some(Value::Null));
        let mut wire = serializer
            .serialize_struct("PendingVerificationData", 4 + usize::from(explicit_null))?;
        wire.serialize_field("mutation_id", &self.mutation_id)?;
        wire.serialize_field("verification", &self.verification)?;
        wire.serialize_field("arguments", &self.arguments)?;
        wire.serialize_field("result", &self.result)?;
        if explicit_null {
            wire.serialize_field("result_is_null", &true)?;
        }
        wire.end()
    }
}

impl<'de> Deserialize<'de> for PendingVerificationData {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Wire {
            mutation_id: String,
            verification: Verification,
            arguments: Value,
            #[serde(default, deserialize_with = "present_json")]
            result: Option<Value>,
            #[serde(default)]
            result_is_null: bool,
        }
        let wire = Wire::deserialize(deserializer)?;
        let result = match (wire.result_is_null, wire.result) {
            (true, Some(Value::Null)) => Some(Value::Null),
            (true, _) => {
                return Err(serde::de::Error::custom(
                    "result_is_null requires a null result",
                ));
            }
            (false, Some(Value::Null)) => None,
            (false, result) => result,
        };
        Ok(Self {
            mutation_id: wire.mutation_id,
            verification: wire.verification,
            arguments: wire.arguments,
            result,
        })
    }
}
