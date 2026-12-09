//! Anthropic Messages <-> OpenAI chat completions and Responses, written here on purpose.
//!
//! Crates checked on 2026-12-09 (docs and source): `llm_bridge_core` 0.5 (the engine behind
//! `agent-proxy-rust-bridge`) covers all three formats but drops thinking blocks and images going to
//! Responses ("lossy downgrade"), keeps no encrypted reasoning, and reads reasoning text events, not the
//! summary ones the ChatGPT backend sends; `anyllm_translate` 0.17 has no Responses; `genai` is a client
//! with its own message model, so signatures, cache breakpoints and the raw stream are lost; `async-openai`
//! has the Responses types but no translation. Revisit `llm_bridge_core` when it keeps reasoning and
//! images, or when modmate serves OpenAI clients (Codex), where its other directions would help.
//! The mock of `tests/mock_llm.rs` checks these translators against an independent implementation.

pub mod chat;
pub mod codex;
pub mod responses;
