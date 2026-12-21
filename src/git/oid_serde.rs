//! Serde helpers for `git2::Oid` (git2 has no serde support): every oid is a hex string.
//! Use with `#[serde(with = "...")]` on the field.

use git2::Oid;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use smallvec::SmallVec;

fn parse<E: serde::de::Error>(s: &str) -> Result<Oid, E> {
    Oid::from_str(s).map_err(E::custom)
}

pub mod oid {
    use super::*;

    pub fn serialize<S: Serializer>(o: &Oid, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&o.to_string())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Oid, D::Error> {
        parse(&String::deserialize(d)?)
    }
}

pub mod opt {
    use super::*;

    pub fn serialize<S: Serializer>(o: &Option<Oid>, s: S) -> Result<S::Ok, S::Error> {
        o.map(|o| o.to_string()).serialize(s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Oid>, D::Error> {
        Option::<String>::deserialize(d)?.map(|s| parse(&s)).transpose()
    }
}

pub mod small {
    use super::*;

    pub fn serialize<S: Serializer>(v: &SmallVec<[Oid; 2]>, s: S) -> Result<S::Ok, S::Error> {
        v.iter().map(|o| o.to_string()).collect::<Vec<_>>().serialize(s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<SmallVec<[Oid; 2]>, D::Error> {
        Vec::<String>::deserialize(d)?.iter().map(|s| parse(s)).collect()
    }
}
