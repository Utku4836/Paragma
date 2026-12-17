//! Read existing flagged rule receipts without opening agent transcripts.

use crate::note::Note;
use crate::output::one_line;
use crate::project::Project;
use crate::state::State;

/// The rules the user had to say again and again, for the top of the brief.
pub fn flagged_rules(project: &Project, state: &State) -> Vec<String> {
    let flagged: Vec<String> =
        state.get("decide:flagged").and_then(|v| serde_json::from_str(&v).ok()).unwrap_or_default();
    if flagged.is_empty() {
        return Vec::new();
    }
    let rules = crate::project::files::read_text(&project.note_file(crate::record::RULES_FILE)).unwrap_or_default();
    let note = Note::parse(&rules);
    note.body
        .lines()
        .filter_map(crate::note::rule_line)
        .filter(|(id, _)| flagged.iter().any(|f| f == id))
        .map(|(id, text)| {
            let n = state
                .get(&format!("decide:again:{id}"))
                .and_then(|v| serde_json::from_str::<Vec<String>>(&v).ok())
                .map_or(0, |v| v.len());
            format!("the user had to say {id} again ({n} times): follow it every time: {}", one_line(text, 120))
        })
        .collect()
}
