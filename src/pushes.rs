//! Routes daemon pushes to interfaces.

use crate::{auth_sessions, auth_tickets, invites, ipc, microtxn, networking};

/// Drain pushes from the connection.
pub fn pump() {
    crate::game_server::tick();
    let Some(daemon) = ipc::current() else { return };
    let pushes = daemon.take_pushes();
    if pushes.is_empty() {
        return;
    }
    auth_tickets::deliver(&pushes);
    auth_sessions::deliver(&pushes);
    microtxn::deliver(&pushes);
    invites::deliver(&pushes);
    networking::deliver(&pushes);
}
