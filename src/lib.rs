//! Library face of the `crew` binary, so tests, benchmarks and fuzz targets can reach the code.
#![allow(dead_code)]
#[path = "agents.rs"] pub mod agents;
#[path = "core.rs"] pub mod core;
#[path = "fleet.rs"] pub mod fleet;
#[path = "identity.rs"] pub mod identity;
#[path = "roles.rs"] pub mod roles;
#[path = "rules.rs"] pub mod rules;

#[cfg(kani)]
#[path = "../tests/verify/kani_proofs.rs"]
mod kani_proofs;
