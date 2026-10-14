//! Save states (feature `savestate`): serde helpers for the arrays serde does not cover (more
//! than 32 elements), boxed or not, as `#[serde(with = "crate::state::big")]`.

/// `[T; N]` of any length, as a sequence.
pub mod big {
    use serde::de::Error;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<S: Serializer, T: Serialize, const N: usize>(a: &[T; N], s: S) -> Result<S::Ok, S::Error> {
        s.collect_seq(a.iter())
    }

    pub fn deserialize<'de, D: Deserializer<'de>, T: Deserialize<'de>, const N: usize>(d: D) -> Result<[T; N], D::Error> {
        let v: Vec<T> = Vec::deserialize(d)?;
        let n = v.len();
        v.try_into().map_err(|_| D::Error::custom(format!("an array of {n}, not {N}")))
    }
}

/// `Box<[T; N]>` of any length, as a sequence.
pub mod big_box {
    use serde::{Deserializer, Serializer};

    pub fn serialize<S: Serializer, T: serde::Serialize, const N: usize>(a: &Box<[T; N]>, s: S) -> Result<S::Ok, S::Error> {
        super::big::serialize(a, s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>, T: serde::Deserialize<'de>, const N: usize>(d: D) -> Result<Box<[T; N]>, D::Error> {
        super::big::deserialize(d).map(Box::new)
    }
}
