//! Routes daemon pushes to interfaces.

use crate::{auth_tickets, ipc, microtxn};

/// Drain pushes from the connection.
pub fn pump() {
    let Some(daemon) = ipc::current() else { return };
    let pushes = daemon.take_pushes();
    if pushes.is_empty() {
        return;
    }
    auth_tickets::deliver(&pushes);
    microtxn::deliver(&pushes);
}
