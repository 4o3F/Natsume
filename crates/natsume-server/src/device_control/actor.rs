use std::time::Duration;

mod lease;
mod registry;
mod runtime;
#[cfg(test)]
mod tests;

const MAILBOX_CAPACITY: usize = 8;
pub(super) const TARGET_REFRESH_INTERVAL: Duration = Duration::from_mins(1);
pub(super) const TRANSIENT_RETRY_DELAY: Duration = Duration::from_secs(5);
pub(super) const TRANSIENT_FAILURE_LIMIT: u8 = 3;

pub(super) use lease::{DeviceConnectionState, FenceKind, FenceReason, LeaseEnd};
pub(crate) use registry::LiveLeaseView;
pub(super) use registry::{DeviceHandle, DeviceRegistry};
#[cfg(test)]
pub(super) use tests::{spawn_panicking_actor, spawn_test_actor};
