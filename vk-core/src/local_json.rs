//! Bounded local numeric data. No scripts, interpolation, URLs, or general JSON values.
use serde::{Deserialize, Serialize, de};
use std::{collections::BTreeMap, fmt};

pub const MAX_BYTES: usize = 8 * 1024;
pub const MAX_BINDINGS: usize = 8;
const MAX_FIELDS: usize = 16;
pub const MAX_KEY: usize = 32;
const MAX_MAGNITUDE: f64 = 1_000_000_000.;
pub const FRESH_SECONDS: u64 = 15;
pub type Values = BTreeMap<String, String>;

/// This settings object travels only in the explicit, same-user configure request.
/// It is not part of Config, State, or either portable theme representation.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    pub path: String,
    pub keys: Vec<String>,
}

impl fmt::Debug for Settings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LocalJsonSettings").finish_non_exhaustive()
    }
}

impl Settings {
    pub fn valid(&self) -> bool {
        windows_path(&self.path)
            && (1..=MAX_BINDINGS).contains(&self.keys.len())
            && self
                .keys
                .iter()
                .enumerate()
                .all(|(i, key)| valid_key(key) && !self.keys[..i].contains(key))
    }
}

pub fn valid_key(key: &str) -> bool {
    let mut chars = key.bytes();
    key.len() <= MAX_KEY
        && chars
            .next()
            .is_some_and(|x| x.is_ascii_lowercase() || x == b'_')
        && chars.all(|x| x.is_ascii_lowercase() || x.is_ascii_digit() || x == b'_')
}

/// Syntax only. The Windows reader also checks the actual drive and file type.
pub fn windows_path(path: &str) -> bool {
    let [drive, b':', b'\\' | b'/', ..] = path.as_bytes() else {
        return false;
    };
    if !drive.is_ascii_alphabetic() || path.encode_utf16().count() > 255 {
        return false;
    }
    let mut parts = path[3..].split(['\\', '/']).peekable();
    while let Some(part) = parts.next() {
        if part.is_empty()
            || part.ends_with(['.', ' '])
            || part
                .chars()
                .any(|ch| ch.is_control() || "<>:\"|?*".contains(ch))
            || reserved_name(part)
        {
            return false;
        }
        if parts.peek().is_none() {
            return part
                .rsplit_once('.')
                .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("json"));
        }
    }
    false
}

fn reserved_name(part: &str) -> bool {
    let stem = part
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"))
        .is_some_and(|s| {
            matches!(
                s,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
}

struct Numbers(BTreeMap<String, f64>);
impl<'de> Deserialize<'de> for Numbers {
    fn deserialize<D: de::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct NumericObject;
        impl<'de> de::Visitor<'de> for NumericObject {
            type Value = Numbers;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a small flat object of finite numbers")
            }
            fn visit_map<M: de::MapAccess<'de>>(self, mut map: M) -> Result<Numbers, M::Error> {
                let mut numbers = BTreeMap::new();
                while let Some((name, value)) = map.next_entry::<String, f64>()? {
                    if !valid_key(&name)
                        || !value.is_finite()
                        || value.abs() > MAX_MAGNITUDE
                        || numbers.len() == MAX_FIELDS
                        || numbers.insert(name, value).is_some()
                    {
                        return Err(de::Error::custom("invalid or duplicate numeric field"));
                    }
                }
                Ok(Numbers(numbers))
            }
        }
        d.deserialize_map(NumericObject)
    }
}

/// Keep only the already approved, actively bound values. The original bytes
/// and any unbound fields go out of scope before this returns.
pub fn selected_values(bytes: &[u8], keys: &[String]) -> Option<Values> {
    if bytes.len() > MAX_BYTES {
        return None;
    }
    let Numbers(mut values) = serde_json::from_slice(bytes).ok()?;
    Some(
        keys.iter()
            .take(MAX_BINDINGS)
            .filter_map(|key| {
                values
                    .remove(key)
                    .map(|value| (key.clone(), readout(value)))
            })
            .collect(),
    )
}

fn readout(value: f64) -> String {
    if value == 0. {
        "0".into()
    } else if value.abs() < 0.01 {
        format!("{value:.2e}")
    } else {
        format!("{value:.2}")
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_unc_aliases_devices_and_relative_file_names_before_any_io() {
        assert!(windows_path(r"C:\Users\guest\副屏.json"));
        assert!(windows_path("D:/panels/monitor.JSON"));
        for name in [
            "telemetry.json",
            r"C:telemetry.json",
            r"C:\..\telemetry.json",
            r"C:\data.\telemetry.json",
            r"C:\data\probe.json:stream",
            r"C:\data\NUL.json",
            r"C:\COM¹.json",
            r"\\?\C:\telemetry.json",
            r"\\server\share\telemetry.json",
            "//server/share/telemetry.json",
            "https://example.invalid/telemetry.json",
            r"C:\folder\",
            "C:\\a\0.json",
            r"C:\*.json",
        ] {
            assert!(!windows_path(name), "{name:?}");
        }
        assert!(!windows_path(&format!("C:\\{}.json", "x".repeat(255))));
    }

    #[test]
    fn selecting_zero_only_preserves_no_other_json_value() {
        let keys = ["zero".into(), "tiny".into(), "missing".into()];
        let result =
            selected_values(br#"{"zero": -0.0, "tiny": 0.001, "private": 41}"#, &keys).unwrap();
        assert_eq!(
            result,
            Values::from([
                ("tiny".into(), "1.00e-3".into()),
                ("zero".into(), "0".into())
            ])
        );
        for bad in [
            "[]",
            "null",
            r#"{"zero":true}"#,
            r#"{"zero":"1"}"#,
            r#"{"zero":null}"#,
            r#"{"zero":[]}"#,
            r#"{"zero":{"a":0}}"#,
            r#"{"zero":1,"zero":0}"#,
            r#"{"a/b":3}"#,
            r#"{"zero":1000000001}"#,
            r#"{"zero":1e500}"#,
        ] {
            assert!(selected_values(bad.as_bytes(), &keys).is_none(), "{bad}");
        }
        let many = (0..17)
            .map(|n| format!("\"key{n}\":1"))
            .collect::<Vec<_>>()
            .join(",");
        assert!(selected_values(format!("{{{many}}}").as_bytes(), &keys).is_none());
        assert!(selected_values(&vec![b' '; MAX_BYTES + 1], &keys).is_none());
    }
}
