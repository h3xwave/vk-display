//! One bounded display number, not a command, path, or arbitrary text.
use serde::{Deserialize, Serialize};
use std::fmt;

pub const KEY: &str = "cli.value";
pub const MAX_ABS: f64 = 1_000_000_000.0;

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "f64", into = "f64")]
pub struct Value(i64);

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
