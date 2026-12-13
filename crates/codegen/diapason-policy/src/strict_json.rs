//! Reject duplicate object keys before deserializing policy data or fixtures.
use serde::de::{Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};
use std::fmt;

/// Check a single object, including objects inside arrays. Preserve the
/// original bytes for hashing and evaluation instead of normalizing numbers.
pub(crate) fn valid_object(bytes: &[u8]) -> bool {
    bytes.trim_ascii_start().starts_with(b"{") && serde_json::from_slice::<Checked>(bytes).is_ok()
}

struct Checked;

impl<'de> Deserialize<'de> for Checked {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(Checked)
    }
}

impl<'de> Visitor<'de> for Checked {
    type Value = Self;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("JSON with unique object keys")
    }

    fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Self, M::Error> {
        let mut keys = std::collections::BTreeSet::new();
        while let Some(key) = map.next_key::<String>()? {
            if !keys.insert(key) {
                return Err(serde::de::Error::custom("duplicate key"));
            }
            let _value = map.next_value::<Checked>()?;
        }
        Ok(self)
    }

    fn visit_seq<S: SeqAccess<'de>>(self, mut seq: S) -> Result<Self, S::Error> {
        while seq.next_element::<Checked>()?.is_some() {}
        Ok(self)
    }

    fn visit_unit<E>(self) -> Result<Self, E> {
        Ok(self)
    }
    fn visit_bool<E>(self, _: bool) -> Result<Self, E> {
        Ok(self)
    }
    fn visit_str<E>(self, _: &str) -> Result<Self, E> {
        Ok(self)
    }
    fn visit_u64<E>(self, _: u64) -> Result<Self, E> {
        Ok(self)
    }
    fn visit_i64<E>(self, _: i64) -> Result<Self, E> {
        Ok(self)
    }
    fn visit_f64<E>(self, _: f64) -> Result<Self, E> {
        Ok(self)
    }
}

#[cfg(test)]
mod tests {
    use super::valid_object;
    use rstest::rstest;

    #[rstest]
    #[case(r#"{"a":[{"a":1},{"a":true}],"b":[null,-5,2.5,"s"]}"#, true)]
    #[case(r#"{"a":1,"a":2}"#, false)]
    #[case(r#"{"items":[{"a":1,"\u0061":2}]}"#, false)]
    #[case(r#"{}{}"#, false)]
    #[case("[]", false)]
    #[case("{", false)]
    fn requires_unique_decoded_keys_per_object(#[case] source: &str, #[case] accepted: bool) {
        assert_eq!(valid_object(source.as_bytes()), accepted);
    }
}
