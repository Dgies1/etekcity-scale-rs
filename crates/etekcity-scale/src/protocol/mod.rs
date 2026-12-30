//! Per-model wire formats: frame parsing and command building.
//!
//! Everything here is pure: no I/O, no clocks except where a function's name
//! says otherwise (each such function has a variant that takes the time as a
//! parameter, for tests).

pub mod a5;
pub mod efsc651;
pub mod esf24;
pub mod esf551;
pub mod fit8s;
