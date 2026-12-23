//! ettin coordinates coding agents across local projects.
//!
//! One scheduler process owns every decision. The command line, and later the dashboard, are clients
//! that send it requests, so work continues when they close.
//!
//! - [`handoff`] reads what a controller submits and checks it.
//! - [`engine`] holds the scheduling rules. It does no input or output and never reads a clock.
//! - [`scheduler`] applies the engine to the real world: storage, processes and files.
//! - [`host`] is the small process that owns one attempt of one task.
//! - [`tools`] lets the agent in an attempt run the checks of its task.
//! - [`ipc`] carries requests from clients to the scheduler.
//! - [`dashboard`] is the window for people, and the only place to approve a run.
//! - [`desktop`] is what ettin changes outside of its own folder.
//! - [`guide`] is the manual for agents that prepare work.
//! - [`snapshot`] saves the state of a workspace before a run.
//! - [`setup`] writes the first settings for the dashboard.
//! - [`update`] replaces the installed programs with a new version.

pub mod adapter;
pub mod claim;
pub mod clock;
pub mod config;
pub mod dashboard;
pub mod desktop;
pub mod engine;
pub mod evidence;
pub mod files;
pub mod guide;
pub mod handoff;
pub mod host;
pub mod ipc;
pub mod model;
pub mod process;
pub mod report;
pub mod scheduler;
pub mod setup;
pub mod snapshot;
pub mod store;
pub mod tools;
pub mod update;
