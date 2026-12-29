//! What a workspace keeps: free notes and a todo list. A todo has no `done` field: marking one done
//! removes it, so "done" is never a stored state.

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Note {
    pub id: u64,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Todo {
    pub id: u64,
    pub text: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WorkspaceNotes {
    pub notes: Vec<Note>,
    pub todos: Vec<Todo>,
}

/// The id for a new note or todo: one more than the largest existing id, or 1. Notes and todos share
/// this, so the caller keeps no counter of its own.
pub fn next_id(existing: &[u64]) -> u64 {
    // Saturating: a hand-edited file with u64::MAX must not panic; the id then repeats, which is no worse.
    existing.iter().max().map_or(1, |&m| m.saturating_add(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn next_id_is_one_past_the_largest_or_one() {
        assert_eq!(next_id(&[]), 1);
        assert_eq!(next_id(&[1, 3]), 4);
        assert_eq!(next_id(&[3, 1]), 4);
    }

    #[test]
    fn next_id_does_not_panic_at_the_top_of_the_range() {
        assert_eq!(next_id(&[u64::MAX]), u64::MAX);
    }
}
