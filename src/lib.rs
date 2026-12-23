//! Stand-in steamclient.so.

#[macro_use]
mod sret;

mod a2s;
mod account;
mod activity;
mod apps;
mod auth_sessions;
mod auth_tickets;
mod avatars;
mod client;
mod client_only;
pub mod cloud;
mod community;
mod coordinator;
pub mod exports;
mod favorites;
mod followers;
mod friends;
mod game_calls;
mod game_server;
mod game_server_stats;
mod global_stats;
mod guard;
mod host_path;
mod http;
mod iface;
mod input;
mod inventory;
mod invites;
pub mod ipc;
mod launcher;
mod leaderboards;
mod licensing;
mod lobbies;
pub mod log;
#[cfg(target_os = "macos")]
mod mac_ipc;
mod matchmaking;
mod microphone;
mod microtxn;
pub mod networking;
#[cfg_attr(not(gns), allow(dead_code))]
mod networking_cert;
#[cfg_attr(not(gns), allow(dead_code))]
mod p2p;
mod pack;
mod parties;
mod published_files;
mod pushes;
mod query_responder;
mod remote_saves;
mod remote_storage;
mod screenshots;
mod servers;
mod session_link;
mod shared_files;
pub mod state;
mod stats;
mod stubs;
mod timeline;
mod timing;
#[cfg_attr(target_os = "macos", allow(dead_code))]
mod trace;
mod ugc;
mod ugc_social;
mod user;
mod user_stats;
mod utils;
mod voice;
mod voice_codec;
mod workshop;
