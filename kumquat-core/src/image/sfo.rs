//! PARAM.SFO (psdevwiki "PARAM.SFO"): a header, an index of entries, a key table and a data
//! table. Values are UTF-8 strings (fmt 0x0204, or 0x0004 "special" UTF-8) or 32-bit integers
//! (fmt 0x0404).

use super::{le16, le32};

#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub enum Value {
    Str(String),
    Int(u32),
    /// A UTF-8-S value: raw bytes (save-data titles use it for binary blobs).
    Bytes(Vec<u8>),
}

#[derive(Clone, Debug, Default)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct Sfo {
    pub entries: Vec<(String, Value)>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct BadSfo;

impl Sfo {
    pub fn parse(b: &[u8]) -> Result<Sfo, BadSfo> {
        if b.len() < 20 || &b[..4] != b"\0PSF" {
            return Err(BadSfo);
        }
        let keys = le32(b, 8) as usize;
        let data = le32(b, 12) as usize;
        let n = le32(b, 16) as usize;
        let mut entries = Vec::with_capacity(n);
        for i in 0..n {
            let e = 20 + i * 16;
            if e + 16 > b.len() {
                return Err(BadSfo);
            }
            let key_off = keys + le16(b, e) as usize;
            let fmt = le16(b, e + 2);
            let len = le32(b, e + 4) as usize;
            let off = data + le32(b, e + 12) as usize;
            let key_end = b.get(key_off..).and_then(|s| s.iter().position(|&c| c == 0)).ok_or(BadSfo)?;
            let key = String::from_utf8_lossy(&b[key_off..key_off + key_end]).into_owned();
            let raw = b.get(off..off + len).ok_or(BadSfo)?;
            let v = match fmt {
                0x0404 if len >= 4 => Value::Int(le32(raw, 0)),
                0x0204 => {
                    let end = raw.iter().position(|&c| c == 0).unwrap_or(raw.len());
                    Value::Str(String::from_utf8_lossy(&raw[..end]).into_owned())
                }
                _ => Value::Bytes(raw.to_vec()),
            };
            entries.push((key, v));
        }
        Ok(Sfo { entries })
    }

    pub fn get(&self, key: &str) -> Option<&Value> {
        self.entries.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }

    pub fn str(&self, key: &str) -> Option<&str> {
        match self.get(key) {
            Some(Value::Str(s)) => Some(s),
            _ => None,
        }
    }

    pub fn int(&self, key: &str) -> Option<u32> {
        match self.get(key) {
            Some(Value::Int(v)) => Some(*v),
            _ => None,
        }
    }

    /// Builds an SFO (for tests and for the save-data utility's PARAM.SFO).
    pub fn build(&self) -> Vec<u8> {
        let mut keys = Vec::new();
        let mut data = Vec::new();
        let mut index = Vec::new();
        for (k, v) in &self.entries {
            let key_off = keys.len() as u16;
            keys.extend_from_slice(k.as_bytes());
            keys.push(0);
            let (fmt, raw): (u16, Vec<u8>) = match v {
                Value::Int(i) => (0x0404, i.to_le_bytes().to_vec()),
                Value::Str(s) => {
                    let mut r = s.as_bytes().to_vec();
                    r.push(0);
                    (0x0204, r)
                }
                Value::Bytes(b) => (0x0004, b.clone()),
            };
            let max = raw.len().div_ceil(4) * 4;
            index.extend_from_slice(&key_off.to_le_bytes());
            index.extend_from_slice(&fmt.to_le_bytes());
            index.extend_from_slice(&(raw.len() as u32).to_le_bytes());
            index.extend_from_slice(&(max as u32).to_le_bytes());
            index.extend_from_slice(&(data.len() as u32).to_le_bytes());
            data.extend_from_slice(&raw);
            data.resize(data.len() + max - raw.len(), 0);
        }
        keys.resize(keys.len().div_ceil(4) * 4, 0);
        let key_start = 20 + index.len();
        let data_start = key_start + keys.len();
        let mut out = b"\0PSF".to_vec();
        out.extend_from_slice(&0x0101u32.to_le_bytes());
        out.extend_from_slice(&(key_start as u32).to_le_bytes());
        out.extend_from_slice(&(data_start as u32).to_le_bytes());
        out.extend_from_slice(&(self.entries.len() as u32).to_le_bytes());
        out.extend(index);
        out.extend(keys);
        out.extend(data);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let sfo = Sfo {
            entries: vec![
                ("CATEGORY".into(), Value::Str("UG".into())),
                ("DISC_ID".into(), Value::Str("ULUS10000".into())),
                ("PARENTAL_LEVEL".into(), Value::Int(1)),
                ("TITLE".into(), Value::Str("Kumquat test".into())),
            ],
        };
        let back = Sfo::parse(&sfo.build()).unwrap();
        assert_eq!(back.str("TITLE"), Some("Kumquat test"));
        assert_eq!(back.str("DISC_ID"), Some("ULUS10000"));
        assert_eq!(back.int("PARENTAL_LEVEL"), Some(1));
        assert_eq!(back.get("NOPE"), None);
        assert_eq!(Sfo::parse(b"junk").err(), Some(BadSfo));
    }
}
