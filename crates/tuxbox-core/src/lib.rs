//! Every TuxBox tool, independent of any user interface.
//!
//! A [`Tool`] describes what it accepts, which settings it has and how to run it. The desktop app,
//! the command line and the MCP server are all generated from the same [`catalog`].

pub mod catalog;
pub mod engine;
pub mod job;
pub mod tool;
pub mod tools;
pub mod update;

pub use engine::{Missing, Outdated, Requirement};
pub use job::{Job, Mark, Monitor, Output, OutputDir, Row, Tone};
pub use tool::{Board, Category, Control, Field, Input, Item, ItemControl, Run, Settings, Tool};
