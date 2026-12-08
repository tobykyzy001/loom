//! Domain handlers composed by the unchanged API route table.

mod artifacts;
mod auth;
mod grants;
mod install;
mod memories;
mod models;
mod nodes;
mod pipelines;
mod plans;
mod projects;
mod sources;
mod system;
mod tickets;

pub(crate) use artifacts::*;
pub(crate) use auth::*;
pub(crate) use grants::*;
pub(crate) use install::*;
pub(crate) use memories::*;
pub(crate) use models::*;
pub(crate) use nodes::*;
pub(crate) use pipelines::*;
pub(crate) use plans::*;
pub(crate) use projects::*;
pub(crate) use sources::*;
pub(crate) use system::*;
pub(crate) use tickets::*;
