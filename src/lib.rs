// The part that builds for WebAssembly as well (ADR 0020): config, translation, prompts and plans.
pub mod complete;
pub mod config;
pub mod edit;
pub mod mode;
pub mod options;
#[cfg(test)]
mod testkit;
pub mod translate;
pub mod upstream;
pub mod usage;
pub mod vscode_plan;

#[cfg(feature = "native")]
pub mod chatgpt;
// What talks to the network, starts processes or serves requests.
#[cfg(feature = "native")]
pub mod auth;
#[cfg(feature = "native")]
pub mod discover;
#[cfg(feature = "native")]
pub mod harness;
#[cfg(feature = "native")]
pub mod keychain;
#[cfg(feature = "native")]
pub mod launch;
#[cfg(feature = "native")]
pub mod mcp;
#[cfg(feature = "native")]
pub mod opencode;
#[cfg(feature = "native")]
pub mod outside;
#[cfg(feature = "native")]
pub mod probe;
#[cfg(feature = "native")]
pub mod process;
#[cfg(feature = "native")]
pub mod replay;
#[cfg(feature = "native")]
pub mod router;
#[cfg(feature = "native")]
pub mod threads;
