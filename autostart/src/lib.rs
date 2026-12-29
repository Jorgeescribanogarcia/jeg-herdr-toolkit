//! `herdr-autostart`'s pieces, as a library so its own binary and tests can share them: the Windows
//! Startup entry and `resume_agents_on_restore` toggle (also used by the settings panel), and opening
//! the configured profiles (`launch`, used only by this crate's own `main.rs`).

pub mod failure;
pub mod herdr_config;
pub mod launch;
pub mod startup;
