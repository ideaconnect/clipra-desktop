//! AI agents control Clipra (docs/agents/control.md): `clipra --mcp` is a Model Context Protocol
//! server with a tool for each of the editor's features but a few (see "Not covered yet"):
//! projects, media, the timeline, layers, the look of clips, text, captions, Edit by text,
//! frames to look at, export and the AI models.
//!
//! The tools act on the open Clipra window when there is one, so the user watches every edit
//! land in the editor and can undo it there; without a window they run headless, on the same
//! project library. The choice is made for each call:
//!
//! ```text
//! agent --stdio--> clipra --mcp (mcp, router) --socket (link)--> the window (tools on LiveHost)
//!                                    \--------------------------> headless (tools on HeadlessHost)
//! ```
//!
//! [`tools`] holds the catalog, written once against the [`Host`] seam: the window implements it
//! on its UI thread (`clipra-ui`), [`headless::HeadlessHost`] with a session of its own. Every edit
//! is an `EditCommand` of `clipra-model`, the same the editor's buttons apply, so the project
//! format, the undo history and the editor's rules hold for agents too. Nothing here reaches the
//! network except a model download the agent asks for.

pub mod engine;
pub mod headless;
pub mod host;
pub mod jobs;
pub mod link;
pub mod mcp;
pub mod router;
pub mod tools;

mod base64;
mod describe;

pub use engine::{Engine, Gpu};
pub use host::{Host, HostError, Mode, View};
pub use jobs::Jobs;
pub use tools::ToolResult;
