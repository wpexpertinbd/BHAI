//! BHAI core. Everything that decides anything lives here; the Tauri shell only wires it to a window
//! and the React UI only draws what it is told. Nothing in this crate knows about Tauri or a platform's
//! directories: the shell injects the data directory.

pub mod agent;
pub mod agents;
pub mod backup;
pub mod chat_agent;
pub mod import;
pub mod context;
pub mod browser;
pub mod hub;
pub mod image;
pub mod update;
pub mod usage;
pub mod engine;
pub mod llm;
pub mod memory;
pub mod servers;
pub mod model;
pub mod paths;
pub mod shell;
pub mod store;
pub mod tasks;
pub mod tools;
pub mod voice;
pub mod voice_convert;
pub mod voice_learn;
pub mod docs;
pub mod made;
pub mod suggest;
pub mod limits;
pub mod outside;
pub mod unzip;
pub mod web_render;
pub mod docs_write;
pub mod ocr;
pub mod picture;
pub mod web;
pub mod control;
pub mod mac;
pub mod mail;
pub mod oauth;
pub mod mcp;
pub mod plugins;
pub mod devservers;
pub mod talk;
pub mod instant;

pub use reqwest;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Msg(String),
    #[error("file error: {0}")]
    Io(#[from] std::io::Error),
    #[error("data error: {0}")]
    Json(#[from] serde_json::Error),
}

impl Error {
    pub fn msg(s: impl Into<String>) -> Self {
        Error::Msg(s.into())
    }
}

pub type Result<T> = std::result::Result<T, Error>;

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub fn new_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}
