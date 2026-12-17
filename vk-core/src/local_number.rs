//! Fixed, bounded display values, not commands, paths, or arbitrary text.
use serde::{Deserialize, Serialize};
use std::fmt;

pub const KEY: &str = "cli.value";
pub const PAIR_A_KEY: &str = "cli.a";
pub const PAIR_B_KEY: &str = "cli.b";
pub const MAX_ABS: f64 = 1_000_000_000.0;

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "f64", into = "f64")]
pub struct Value(i64);

/// Both fields must deserialize as validated numbers before a pair can exist.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Pair {
    pub a: Value,
    pub b: Value,
}

impl<'de> Deserialize<'de> for Pair {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::{MapAccess, Visitor, value::MapAccessDeserializer};

        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Fields {
            a: Value,
            b: Value,
        }

        struct PairObject;
        impl<'de> Visitor<'de> for PairObject {
            type Value = Pair;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an object containing exactly the two numeric fields a and b")
            }

            fn visit_map<M: MapAccess<'de>>(self, map: M) -> Result<Pair, M::Error> {
                let Fields { a, b } = Fields::deserialize(MapAccessDeserializer::new(map))?;
                Ok(Pair { a, b })
            }
        }

        // Deriving Deserialize directly would also accept an unnamed sequence.
        deserializer.deserialize_map(PairObject)
    }
}

pub fn is_binding(key: &str) -> bool {
    matches!(key, KEY | PAIR_A_KEY | PAIR_B_KEY)
}

impl TryFrom<f64> for Value {
    type Error = &'static str;

    fn try_from(n: f64) -> Result<Self, Self::Error> {
        if !n.is_finite() || n.abs() > MAX_ABS {
            return Err("推送数值须有限，绝对值不能超过十亿");
        }
        Ok(Self((n * 1000.).round() as i64))
    }
}

impl From<Value> for f64 {
    fn from(value: Value) -> Self {
        value.0 as f64 / 1000.
    }
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&f64::from(*self), f)
    }
}

impl fmt::Debug for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Value(..)")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_number_pair_allows_only_two_named_finite_fields() {
        let pair = serde_json::from_str::<Pair>(r#"{"a":0,"b":-3.1256}"#).unwrap();
        assert_eq!(pair.a.to_string(), "0");
        assert_eq!(pair.b.to_string(), "-3.126");
        assert_eq!(
            serde_json::to_value(pair).unwrap(),
            serde_json::json!({ "a": 0.0, "b": -3.126 })
        );
        assert_eq!(format!("{pair:?}"), "Pair { a: Value(..), b: Value(..) }");
        for invalid in [
            r#"{"a":1}"#,
            r#"{"a":1,"b":2,"c":3}"#,
            r#"{"a":1,"b":"2"}"#,
            r#"{"a":1,"b":null}"#,
            r#"{"a":1,"b":1e309}"#,
            r#"{"a":1,"b":-1000000001}"#,
            r#"{"a":1,"a":2,"b":3}"#,
            "[1,2]",
        ] {
            assert!(serde_json::from_str::<Pair>(invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn local_number_is_bounded_rounded_and_not_printed_by_debug() {
        for (input, expected) in [
            (0., "0"),
            (-0., "0"),
            (2.5678, "2.568"),
            (-MAX_ABS, "-1000000000"),
        ] {
            let value = Value::try_from(input).unwrap();
            assert_eq!(value.to_string(), expected);
            assert_eq!(format!("{value:?}"), "Value(..)");
            assert_eq!(
                serde_json::from_str::<Value>(&serde_json::to_string(&value).unwrap()).unwrap(),
                value
            );
        }
        assert!(Value::try_from(1_000_000_001.0).is_err());
        assert!(Value::try_from(f64::NAN).is_err());
    }
}
