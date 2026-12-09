//! Wire types for the T3 server protocol: generated serde types from `packages/contracts` plus
//! hand-written RPC envelopes (lane P1, R2 §5). Pure data; no I/O.

// W0 placeholder: keeps planned dependencies compiled and locked. Delete each line once used.
use serde as _;
use serde_json as _;
