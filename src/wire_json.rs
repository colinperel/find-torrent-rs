//! Decode JSON without confusing serde_json's arbitrary-precision number
//! adapter with an actual JSON object containing the adapter's sentinel key.

use serde::de::{self, Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Number, Value};
use std::fmt;

use crate::python::MAX_INT_DIGITS;

/// Decode a size-bounded body without rounding numbers or treating objects
/// as numeric tokens. Rejects any integer longer than CPython's default digit
/// limit, even when it would later be discarded by field validation.
pub fn from_slice(body: &[u8]) -> serde_json::Result<Value> {
    serde_json::from_slice::<WireValue>(body).map(|v| v.0)
}

struct WireValue(Value);

impl<'de> Deserialize<'de> for WireValue {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_any(JsonVisitor).map(Self)
    }
}

struct JsonVisitor;

impl<'de> Visitor<'de> for JsonVisitor {
    type Value = Value;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON value")
    }

    fn visit_unit<E: de::Error>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }
    fn visit_bool<E: de::Error>(self, b: bool) -> Result<Value, E> {
        Ok(b.into())
    }
    fn visit_i64<E: de::Error>(self, n: i64) -> Result<Value, E> {
        Ok(n.into())
    }
    fn visit_u64<E: de::Error>(self, n: u64) -> Result<Value, E> {
        Ok(n.into())
    }
    fn visit_str<E: de::Error>(self, s: &str) -> Result<Value, E> {
        Ok(s.into())
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Value, A::Error> {
        let mut items = Vec::new();
        while let Some(WireValue(value)) = seq.next_element()? {
            items.push(value);
        }
        Ok(Value::Array(items))
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Value, A::Error> {
        let mut fields = Map::new();
        while let Some(WireKey(key)) = map.next_key()? {
            let Some(key) = key else {
                let text: String = map.next_value()?;
                let digits = text.trim_start_matches('-');
                if digits.len() > MAX_INT_DIGITS && digits.bytes().all(|b| b.is_ascii_digit()) {
                    // Python enforces this before reducing duplicate keys or ignoring fields.
                    return Err(de::Error::custom(
                        "JSON integer exceeds the decimal digit limit",
                    ));
                }
                return text
                    .parse::<Number>()
                    .map(Value::Number)
                    .map_err(de::Error::custom);
            };
            let WireValue(value) = map.next_value()?;
            fields.insert(key, value);
        }
        Ok(Value::Object(fields))
    }
}

// serde_json's real map-key deserializer answers deserialize_option with
// visit_some; its synthetic number key forwards it to visit_str instead.
// Distinguish those entry points, not the key text (which is legal in JSON).
// The raw-wire tests pin this adapter behavior, including escaped keys.
struct WireKey(Option<String>);

impl<'de> Deserialize<'de> for WireKey {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_option(KeyVisitor)
    }
}

struct KeyVisitor;

impl<'de> Visitor<'de> for KeyVisitor {
    type Value = WireKey;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON map key")
    }

    fn visit_some<D: Deserializer<'de>>(self, d: D) -> Result<WireKey, D::Error> {
        String::deserialize(d).map(|key| WireKey(Some(key)))
    }

    fn visit_str<E: de::Error>(self, _: &str) -> Result<WireKey, E> {
        Ok(WireKey(None))
    }
}
