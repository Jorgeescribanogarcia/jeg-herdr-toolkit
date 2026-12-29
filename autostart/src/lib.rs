//! Autostart profiles: what herdr opens by itself, one profile per workspace. The data and its rules
//! live here so `common` can validate `settings.toml` without starting any process.

pub mod model;
