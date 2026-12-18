//! Thin host assembly for `kivio-remote`'s `kivio_link` multi-device subsystem.

pub mod cli;
pub mod commands;

pub use kivio_remote::kivio_link::{
    assets, auth, crypto, discovery, environment, ownership, shell, ssh_and_preview, storage,
    tunnel, ClientTunnels, KivioLinkEngine,
};
