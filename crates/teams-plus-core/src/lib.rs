//! Core of Teams+: Microsoft identity sign-in, Microsoft Graph calls for chats and channels,
//! the token exchange that calls need, and safe rendering of message content. It has no user interface, so it is tested on its own.

pub mod auth;
pub mod calling;
pub mod error;
pub mod graph;
pub mod model;
pub mod render;
pub mod store;

pub use error::{Error, Result};
