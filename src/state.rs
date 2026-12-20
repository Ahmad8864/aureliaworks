//! Pipes, users, callbacks and call results.

use std::collections::{HashMap, VecDeque};
use std::sync::{LazyLock, Mutex, MutexGuard};

use aureliaworks_abi::{
    API_CALL_INVALID, CallbackMsg, HSteamPipe, HSteamUser, SteamApiCall, SteamApiCallCompleted,
};

/// `ESteamAPICallFailure` values.
pub mod failure {
    pub const NONE: i32 = -1;
    pub const NETWORK: i32 = 1;
    pub const INVALID_HANDLE: i32 = 2;
    pub const MISMATCHED: i32 = 3;
}

struct Queued {
    user: HSteamUser,
    id: i32,
    data: Box<[u8]>,
}

#[derive(Default)]
struct Pipe {
    users: Vec<HSteamUser>,
    /// Hosts a game server, no user.
    server: bool,
    queue: VecDeque<Queued>,
}

struct Done {
    id: i32,
    data: Box<[u8]>,
    failed: bool,
    /// Smallest buffer older SDKs pass.
    min_len: usize,
}

struct Call {
    pipe: HSteamPipe,
    done: Option<Done>,
    mismatched: bool,
}

/// Outcome of fetching a call result.
#[derive(Debug, PartialEq, Eq)]
pub enum Fetch {
    /// Copied; flag is the I/O failure.
    Copied { failed: bool },
    /// Unknown, pending or mismatched.
    NotReady,
}

/// All per-process client state.
pub struct State {
    next_pipe: HSteamPipe,
    next_user: HSteamUser,
    next_call: SteamApiCall,
    pipes: HashMap<HSteamPipe, Pipe>,
    calls: HashMap<SteamApiCall, Call>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            next_pipe: 1,
            next_user: 1,
            next_call: 1,
            pipes: HashMap::new(),
            calls: HashMap::new(),
        }
    }
}

impl State {
    pub fn create_pipe(&mut self) -> HSteamPipe {
        let pipe = self.next_pipe;
        self.next_pipe = self.next_pipe.checked_add(1).unwrap_or(1);
        self.pipes.insert(pipe, Pipe::default());
        pipe
    }

    pub fn release_pipe(&mut self, pipe: HSteamPipe) -> bool {
        let removed = self.pipes.remove(&pipe).is_some();
        self.calls.retain(|_, call| call.pipe != pipe);
        removed
    }

    pub fn has_pipe(&self, pipe: HSteamPipe) -> bool {
        self.pipes.contains_key(&pipe)
    }

    pub fn pipe_count(&self) -> usize {
        self.pipes.len()
    }

    /// Zero when the pipe is unknown.
    pub fn connect_user(&mut self, pipe: HSteamPipe) -> HSteamUser {
        let Some(entry) = self.pipes.get_mut(&pipe) else {
            return 0;
        };
        let user = self.next_user;
        self.next_user = self.next_user.checked_add(1).unwrap_or(1);
        entry.users.push(user);
        user
    }

    /// A game server's user.
    pub fn connect_server(&mut self, pipe: HSteamPipe) -> HSteamUser {
        let user = self.connect_user(pipe);
        if let Some(entry) = self.pipes.get_mut(&pipe) {
            entry.server = true;
        }
        user
    }

    pub fn release_user(&mut self, pipe: HSteamPipe, user: HSteamUser) {
        if let Some(entry) = self.pipes.get_mut(&pipe) {
            entry.users.retain(|u| *u != user);
            entry.queue.retain(|q| q.user != user);
        }
    }

    pub fn has_user(&self, pipe: HSteamPipe, user: HSteamUser) -> bool {
        self.pipes
            .get(&pipe)
            .is_some_and(|entry| entry.users.contains(&user))
    }

    /// Pipes with a connected user.
    ///
    /// Server pipes hear no user news.
    pub fn user_pipes(&self) -> Vec<HSteamPipe> {
        let mut pipes: Vec<HSteamPipe> = self
            .pipes
            .iter()
            .filter(|(_, entry)| !entry.users.is_empty() && !entry.server)
            .map(|(pipe, _)| *pipe)
            .collect();
        pipes.sort_unstable();
        pipes
    }

    /// Queues a callback for the pipe.
    pub fn post_callback(&mut self, pipe: HSteamPipe, id: i32, data: &[u8]) -> bool {
        let Some(entry) = self.pipes.get_mut(&pipe) else {
            return false;
        };
        let user = entry.users.first().copied().unwrap_or(0);
        entry.queue.push_back(Queued {
            user,
            id,
            data: data.into(),
        });
        true
    }

    /// Front callback; valid until freed.
    pub fn next_callback(&self, pipe: HSteamPipe) -> Option<CallbackMsg> {
        let front = self.pipes.get(&pipe)?.queue.front()?;
        Some(CallbackMsg {
            user: front.user,
            callback: front.id,
            param: front.data.as_ptr().cast_mut(),
            param_size: i32::try_from(front.data.len()).unwrap_or(i32::MAX),
        })
    }

    pub fn free_last_callback(&mut self, pipe: HSteamPipe) {
        if let Some(entry) = self.pipes.get_mut(&pipe) {
            entry.queue.pop_front();
        }
    }

    /// New pending call on the pipe.
    pub fn start_call(&mut self, pipe: HSteamPipe) -> SteamApiCall {
        if !self.has_pipe(pipe) {
            return API_CALL_INVALID;
        }
        let call = self.next_call;
        self.next_call = self.next_call.checked_add(1).unwrap_or(1);
        self.calls.insert(
            call,
            Call {
                pipe,
                done: None,
                mismatched: false,
            },
        );
        call
    }

    /// Stores a result and queues 703.
    pub fn finish_call(&mut self, call: SteamApiCall, id: i32, data: &[u8], failed: bool) -> bool {
        self.finish_call_min(call, id, data, failed, data.len())
    }

    /// Like `finish_call`; accepts shorter buffers.
    ///
    /// For structs that grew a tail.
    pub fn finish_call_min(
        &mut self,
        call: SteamApiCall,
        id: i32,
        data: &[u8],
        failed: bool,
        min_len: usize,
    ) -> bool {
        let Some(entry) = self.calls.get_mut(&call) else {
            return false;
        };
        if entry.done.is_some() {
            return false;
        }
        entry.done = Some(Done {
            id,
            data: data.into(),
            failed,
            min_len: min_len.min(data.len()),
        });
        let pipe = entry.pipe;
        let completed = SteamApiCallCompleted {
            call,
            callback: id,
            param_size: u32::try_from(data.len()).unwrap_or(u32::MAX),
        };
        self.post_callback(pipe, SteamApiCallCompleted::ID, &completed.to_bytes())
    }

    /// `Some(failed)` once complete.
    pub fn call_completed(&self, pipe: HSteamPipe, call: SteamApiCall) -> Option<bool> {
        let entry = self.calls.get(&call).filter(|c| c.pipe == pipe)?;
        entry.done.as_ref().map(|done| done.failed)
    }

    pub fn failure_reason(&self, pipe: HSteamPipe, call: SteamApiCall) -> i32 {
        let Some(entry) = self.calls.get(&call).filter(|c| c.pipe == pipe) else {
            return failure::INVALID_HANDLE;
        };
        if entry.mismatched {
            return failure::MISMATCHED;
        }
        match &entry.done {
            Some(done) if done.failed => failure::NETWORK,
            _ => failure::NONE,
        }
    }

    /// Copies and consumes a finished result.
    pub fn fetch_result(
        &mut self,
        pipe: HSteamPipe,
        call: SteamApiCall,
        out: &mut [u8],
        expected: i32,
    ) -> Fetch {
        let Some(entry) = self.calls.get_mut(&call).filter(|c| c.pipe == pipe) else {
            return Fetch::NotReady;
        };
        let Some(done) = &entry.done else {
            return Fetch::NotReady;
        };
        if done.id != expected || out.len() < done.min_len {
            entry.mismatched = true;
            return Fetch::NotReady;
        }
        let n = out.len().min(done.data.len());
        let (head, tail) = out.split_at_mut(n);
        head.copy_from_slice(&done.data[..n]);
        tail.fill(0);
        let failed = done.failed;
        self.calls.remove(&call);
        Fetch::Copied { failed }
    }
}

static STATE: LazyLock<Mutex<State>> = LazyLock::new(Mutex::default);

/// Locks the process-wide state.
pub fn state() -> MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pipes_and_users() {
        let mut s = State::default();
        let pipe = s.create_pipe();
        assert!(pipe > 0);
        let user = s.connect_user(pipe);
        assert!(user > 0);
        assert!(s.has_user(pipe, user));
        assert_eq!(s.connect_user(pipe + 100), 0);
        s.release_user(pipe, user);
        assert!(!s.has_user(pipe, user));
        assert!(s.release_pipe(pipe));
        assert!(!s.release_pipe(pipe));
        assert_eq!(s.pipe_count(), 0);
    }

    #[test]
    fn server_pipes_are_no_user_pipes() {
        let mut s = State::default();
        let (player, server) = (s.create_pipe(), s.create_pipe());
        s.connect_user(player);
        let user = s.connect_server(server);
        assert!(s.has_user(server, user));
        assert_eq!(s.user_pipes(), [player]);
        assert_eq!(s.connect_server(server + 9), 0);
    }

    #[test]
    fn callbacks_stay_until_freed() {
        let mut s = State::default();
        let pipe = s.create_pipe();
        let user = s.connect_user(pipe);
        assert!(s.next_callback(pipe).is_none());
        assert!(s.post_callback(pipe, 101, &[1, 2, 3]));
        assert!(s.post_callback(pipe, 102, &[]));
        let msg = s.next_callback(pipe).unwrap();
        let (u, id, size) = (msg.user, msg.callback, msg.param_size);
        assert_eq!((u, id, size), (user, 101, 3));
        let again = s.next_callback(pipe).unwrap();
        assert_eq!({ again.param }, { msg.param });
        let bytes = unsafe { std::slice::from_raw_parts(msg.param, 3) };
        assert_eq!(bytes, &[1, 2, 3]);
        s.free_last_callback(pipe);
        assert_eq!({ s.next_callback(pipe).unwrap().callback }, 102);
        s.free_last_callback(pipe);
        assert!(s.next_callback(pipe).is_none());
        assert!(!s.post_callback(pipe + 9, 1, &[]));
    }

    #[test]
    fn call_result_flow() {
        let mut s = State::default();
        let pipe = s.create_pipe();
        s.connect_user(pipe);
        let call = s.start_call(pipe);
        assert_ne!(call, API_CALL_INVALID);
        assert_eq!(s.call_completed(pipe, call), None);
        assert_eq!(s.failure_reason(pipe, call), failure::NONE);
        let mut out = [0xffu8; 6];
        assert_eq!(s.fetch_result(pipe, call, &mut out, 9), Fetch::NotReady);

        assert!(s.finish_call(call, 9, &[4, 5, 6, 7], false));
        assert!(!s.finish_call(call, 9, &[], false));
        let msg = s.next_callback(pipe).unwrap();
        assert_eq!({ msg.callback }, SteamApiCallCompleted::ID);
        let raw = unsafe { std::slice::from_raw_parts(msg.param, 16) };
        let expected = SteamApiCallCompleted {
            call,
            callback: 9,
            param_size: 4,
        };
        assert_eq!(raw, &expected.to_bytes());
        assert_eq!(s.call_completed(pipe, call), Some(false));

        assert_eq!(s.fetch_result(pipe, call, &mut out, 8), Fetch::NotReady);
        assert_eq!(s.failure_reason(pipe, call), failure::MISMATCHED);
        assert_eq!(
            s.fetch_result(pipe, call, &mut out[..3], 9),
            Fetch::NotReady
        );
        assert_eq!(
            s.fetch_result(pipe, call, &mut out, 9),
            Fetch::Copied { failed: false }
        );
        assert_eq!(out, [4, 5, 6, 7, 0, 0]);
        assert_eq!(s.failure_reason(pipe, call), failure::INVALID_HANDLE);
    }

    #[test]
    fn grown_results_fit_older_buffers() {
        let mut s = State::default();
        let pipe = s.create_pipe();
        let call = s.start_call(pipe);
        assert!(s.finish_call_min(call, 5, &[1, 2, 3, 4, 5, 6], false, 4));
        let mut short = [0u8; 3];
        assert_eq!(s.fetch_result(pipe, call, &mut short, 5), Fetch::NotReady);
        let mut old = [0xffu8; 4];
        assert_eq!(
            s.fetch_result(pipe, call, &mut old, 5),
            Fetch::Copied { failed: false }
        );
        assert_eq!(old, [1, 2, 3, 4]);
        let call = s.start_call(pipe);
        // Minimum never exceeds the data.
        assert!(s.finish_call_min(call, 5, &[9, 9], false, 99));
        let mut out = [0u8; 2];
        assert!(matches!(
            s.fetch_result(pipe, call, &mut out, 5),
            Fetch::Copied { .. }
        ));
    }

    #[test]
    fn failed_call_reports_network_failure() {
        let mut s = State::default();
        let pipe = s.create_pipe();
        let call = s.start_call(pipe);
        assert!(s.finish_call(call, 3, &[0; 4], true));
        assert_eq!(s.failure_reason(pipe, call), failure::NETWORK);
        assert_eq!(s.call_completed(pipe, call), Some(true));
        let other = s.create_pipe();
        assert_eq!(s.call_completed(other, call), None);
        let mut out = [0u8; 4];
        assert_eq!(
            s.fetch_result(pipe, call, &mut out, 3),
            Fetch::Copied { failed: true }
        );
    }

    #[test]
    fn released_pipe_drops_calls() {
        let mut s = State::default();
        let pipe = s.create_pipe();
        let call = s.start_call(pipe);
        s.release_pipe(pipe);
        assert!(!s.finish_call(call, 1, &[], false));
        assert_eq!(s.start_call(pipe), API_CALL_INVALID);
    }
}
