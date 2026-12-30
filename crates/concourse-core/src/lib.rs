//! Concourse's model: what a row is, how a query is read and ranked, the
//! sources (desktop entries, keybinds, the lamps' JSON, files, repos,
//! clipboard history) and the stores. Pure functions over plain data where it
//! can be: no UI, and no processes except where a function says so.

pub mod art;
pub mod bar;
pub mod calc;
pub mod capture;
pub mod clip;
pub mod config;
pub mod desktop;
pub mod docs;
pub mod files;
pub mod history;
pub mod hypr;
pub mod item;
pub mod lamps;
pub mod markdown;
pub mod matcher;
pub mod memory;
pub mod paths;
pub(crate) mod pool;
pub mod power;
pub mod proc;
pub mod protocol;
pub mod query;
pub mod repos;
pub mod rows;
pub mod share;
pub mod symbols;
pub mod text;
pub mod tiles;
pub mod time;
pub mod yard;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
