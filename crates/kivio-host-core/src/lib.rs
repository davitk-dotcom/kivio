//! State that lives with an execution host, independent of any window, IPC or GUI runtime.
pub mod chat_protocol;
pub mod chat_types;
pub mod context;
pub mod hooks;
pub mod lsp;
pub mod model_database;
pub mod network_proxy;
pub mod oauth;
pub mod ownership;
pub mod settings;
pub mod shell;
pub mod storage;
pub mod turns;

#[cfg(test)]
mod build_channel;
