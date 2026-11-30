//! GameCore's interface: what it asks the daemon and what it makes of the answers. The window
//! itself is in the binary; everything here works without one.

pub mod backend;
pub mod config;
pub mod edit;
pub mod free;
pub mod model;
pub mod protocol;
pub mod view;
