//! Wire types for the T3 server protocol, generated from the Effect schemas in
//! `packages/contracts`. Pure data; no I/O. The RPC envelope and transport live in `t3_client`.
//!
//! Regenerate after a contracts change (from the repo root, after `vp i`):
//!
//! ```sh
//! node packages/contracts/scripts/gen-rust.ts
//! ```
//!
//! It rewrites `src/generated/` and runs `rustfmt`; the output is deterministic. Mapping:
//! tagged unions become enums with an `Unrecognized` fallback that keeps the raw JSON, string
//! literal unions become enums with an `Unrecognized(String)` fallback, branded ids become
//! newtypes, `optional`/`optionalKey` become `Option<T>` (never encoded as `null`),
//! `optional(NullOr(T))` becomes `Option<Option<T>>`, `NullOr(T)` becomes `Option<T>` encoded as
//! `null`, `withDecodingDefault` becomes `#[serde(default)]` with the TS default, and
//! `DateTimeUtc` becomes [`IsoDateTime`]. Compact wire forms (`compactIds`, `compactShell`) are
//! opt-in on the socket and are not generated.

pub mod generated;
pub mod serde_ext;

pub use generated::*;
pub use serde_ext::{IsoDateTime, LenientVec, Never};

/// One method of the `t3` Effect RPC group. `t3_client` sends `TAG` with an encoded `Payload`;
/// a stream answers with `Chunk`s of `Success`, a unary call with one `Exit`.
pub trait Rpc {
    const TAG: &'static str;
    const IS_STREAM: bool;
    type Payload;
    type Success;
    type Error;
}

/// One HTTP route of the environment API.
pub trait HttpRoute {
    const METHOD: &'static str;
    const PATH: &'static str;
    type Request;
    type Success;
}
