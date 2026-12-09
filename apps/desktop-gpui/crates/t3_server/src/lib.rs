//! Server sidecar supervisor: spawn `t3 --bootstrap-fd 0`, readiness proof, restart with
//! backoff, graceful shutdown (lane S1, R4 §3). Never uses `~/.t3` in dev or tests.

// W0 placeholder: keeps planned dependencies compiled and locked. Delete each line once used.
use anyhow as _;
use async_channel as _;
use dirs as _;
use hex as _;
use hmac as _;
use rand as _;
use reqwest as _;
use sha2 as _;
use thiserror as _;
