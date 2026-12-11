# GPUI debug control socket

The control-socket implementation and its full protocol spec land with the GPUI app crate. Its
packaging rule is fixed now because it constrains Cargo feature wiring: the listener must be
compiled only by the non-default `control-socket` feature and must never reach a packaged binary.
Because workspace builds unify features, the app crate must declare
`distribution = ["t3-server-host/distribution"]`, packaging builds must use
`cargo build -p <app> --release --features distribution`, and the release check
`scripts/check-distribution-features.sh` must pass before packaging; any direct or transitive
activation of `test-support` (or of `control-socket` in the app crate's own feature tree) is a
packaging failure.
