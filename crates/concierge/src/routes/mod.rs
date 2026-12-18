//! Domain handlers composed by the unchanged API route table.

mod agent_skills;
mod artifacts;
mod auth;
mod conversations;
mod grants;
mod install;
mod llm;
mod memories;
mod models;
mod nodes;
mod pipelines;
mod plans;
mod projects;
mod sources;
mod ssh_deployments;
mod system;
mod tickets;
mod workspaces;

pub(crate) use agent_skills::*;
pub(crate) use artifacts::*;
pub(crate) use auth::*;
pub(crate) use conversations::*;
pub(crate) use grants::*;
pub(crate) use install::*;
pub(crate) use llm::*;
pub(crate) use memories::*;
pub(crate) use models::*;
pub(crate) use nodes::*;
pub(crate) use pipelines::*;
pub(crate) use plans::*;
pub(crate) use projects::*;
pub(crate) use sources::*;
pub(crate) use ssh_deployments::*;
pub(crate) use system::*;
pub(crate) use tickets::*;
pub(crate) use workspaces::*;
