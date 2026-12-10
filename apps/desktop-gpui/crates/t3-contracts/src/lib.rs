//! JSON bodies for the server's registered Effect RPCs (not transport envelopes).

#[derive(Debug, Clone, Copy)]
pub struct Method {
    pub tag: &'static str,
    pub payload: &'static str,
    pub success: &'static str,
    pub error: &'static str,
    pub is_stream: bool,
}

// `default` handles a missing property. A present null must reach the inner
// type's deserializer, not be swallowed by Option's outer presence bit.
fn present<'de, T: serde::Deserialize<'de>, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

pub mod types {
    include!(concat!(env!("OUT_DIR"), "/types.rs"));
}

include!(concat!(env!("OUT_DIR"), "/methods.rs"));
