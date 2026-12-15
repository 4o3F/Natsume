mod control_keys;
mod devices;
pub(super) mod environment;

use crate::db::{PersistenceError, Transaction};

pub(in crate::component::device) use self::{control_keys::*, devices::*};

pub(super) fn current_unix_ms(transaction: &mut Transaction<'_>) -> Result<i64, PersistenceError> {
    transaction.current_time_unix_ms()
}
