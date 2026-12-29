//! Toggling `[session] resume_agents_on_restore` in herdr's own `config.toml`: turned off while the
//! Windows Startup entry resumes agent panes itself, and handed back when it is disabled.
//!
//! Edited with `toml_edit`, following the shape of `settings::herdr_config::apply`: only the one key
//! is touched, everything else in the file (comments included) is left as it is.

use toml_edit::{DocumentMut, Item, Table, value};

/// Returns the new `config.toml` text with `session.resume_agents_on_restore` set to `resume`.
pub fn set_resume_agents_on_restore(config: &str, resume: bool) -> Result<String, String> {
    let mut doc: DocumentMut = config.parse().map_err(|e| format!("herdr's config.toml cannot be parsed: {e}"))?;
    if doc.get("session").is_none() {
        doc["session"] = Item::Table(Table::new());
    }
    let session = doc["session"].as_table_like_mut().ok_or("[session] is not a table")?;
    session.insert("resume_agents_on_restore", value(resume));
    Ok(doc.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEFAULT: &str =
        include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../settings/src/testdata/herdr-default-config.toml"));

    #[test]
    fn test_set_resume_agents_on_restore_false() {
        let out = set_resume_agents_on_restore(DEFAULT, false).unwrap();
        let doc: DocumentMut = out.parse().unwrap();
        assert_eq!(doc["session"]["resume_agents_on_restore"].as_bool(), Some(false));
        // Unrelated keys and comments are untouched.
        assert!(out.contains("[theme]"), "{out}");
        assert!(out.contains("# Milliseconds between automatic agent restores"), "{out}");
    }

    #[test]
    fn test_set_resume_agents_on_restore_true() {
        let once = set_resume_agents_on_restore(DEFAULT, false).unwrap();
        let out = set_resume_agents_on_restore(&once, true).unwrap();
        let doc: DocumentMut = out.parse().unwrap();
        assert_eq!(doc["session"]["resume_agents_on_restore"].as_bool(), Some(true));
    }

    #[test]
    fn broken_config_is_an_error() {
        assert!(set_resume_agents_on_restore("this = = no", false).is_err());
    }
}
