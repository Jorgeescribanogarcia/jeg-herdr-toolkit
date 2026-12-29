//! Pieces of `herdr-autostart` that other plugin binaries (the settings panel) need too: the Windows
//! Startup entry and the `resume_agents_on_restore` toggle in herdr's own `config.toml`.

pub mod herdr_config;
pub mod startup;
