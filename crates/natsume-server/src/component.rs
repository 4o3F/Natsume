//! Server-owned vertical business components.

pub(crate) mod binding;
pub(crate) mod contest;
pub(crate) mod device;
pub(crate) mod gateway;
pub(crate) mod home;
pub(crate) mod import;
pub(crate) mod operator;
pub(crate) mod photo;
pub(crate) mod power;
pub(crate) mod print;
pub(crate) mod provisioning;
pub(crate) mod runtime;
pub(crate) mod session;
mod target_change;
pub(crate) mod target_submission;

pub(crate) use target_change::{TargetChange, TargetScope};

mod pairing;
