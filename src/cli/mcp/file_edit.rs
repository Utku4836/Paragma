//! Optional local owner grants. These are separate from every read or remote
//! publication grant. This module never spawns pg, syncs, or opens host paths.
use crate::project::{
    Project,
    assets::{self, Asset},
    files,
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

pub(super) const STAT: &str = "pg_file_edit_state";
pub(super) const EDIT: &str = "pg_file_edit";
const MAX_TEXT: usize = 1024 * 1024;
const MAX_GRANTS: usize = 128;

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
enum Permission {
    Annotate,
    Relocate,
    Revise,
}

#[derive(Default)]
pub(super) struct Grants(BTreeMap<String, BTreeSet<Permission>>);

impl Grants {
    pub(super) fn parse(values: Vec<String>) -> Result<Self> {
        ensure!(values.len() <= MAX_GRANTS, "too many local file mutation grants");
        let mut grants = Self::default();
        for value in values {
            let (operation, reference) =
                value.split_once('=').context("use --file-mutation <annotate|relocate|revise>=<file-reference>")?;
            let operation = match operation {
                "annotate" => Permission::Annotate,
                "relocate" => Permission::Relocate,
                "revise" => Permission::Revise,
                _ => anyhow::bail!("unknown local file mutation operation"),
            };
            super::file_view::key(reference)?;
            ensure!(
                grants.0.entry(reference.into()).or_default().insert(operation),
                "duplicate local file mutation grant"
            );
        }
        Ok(grants)
    }

    pub(super) fn active(&self) -> bool {
        !self.0.is_empty()
    }

    pub(super) fn capabilities(&self) -> Value {
        json!({"source":"owner_configured_local_project","grants":self.0,"requires_expected":true,
            "max_text_bytes":MAX_TEXT,"import_paths":false,"automatic_file_transfer":false,"user_files":false})
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Selection {
    #[serde(rename = "scope")]
    _scope: super::file_view::Area,
    project: String,
    reference: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    #[serde(rename = "scope")]
    _scope: super::file_view::Area,
    project: String,
    reference: String,
    expected: String,
    change: Change,
}

#[derive(Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
enum Change {
    Annotate { title: Option<String>, description: Option<String>, tags: Option<Vec<String>> },
    Relocate { destination: String },
    Revise { text: String },
}
impl Change {
    fn permission(&self) -> Permission {
        match self {
            Self::Annotate { .. } => Permission::Annotate,
            Self::Relocate { .. } => Permission::Relocate,
            Self::Revise { .. } => Permission::Revise,
        }
    }
}

fn stamp(project: &Project, a: &Asset) -> Result<String> {
    // Bind the expected value to the current Project record and everything
    // that could alter what an already reviewed change would replace.
    let root = project.dir.canonicalize()?;
    Ok(files::digest(&serde_json::to_vec(&(
        "paragma-local-file-edit-v1",
        root.to_string_lossy(),
        &a.reference,
        &a.owner,
        &a.name,
        &a.revision,
        &a.rel,
        &a.display_rel,
        &a.title,
        &a.description,
        &a.tags,
    ))?))
}

fn authorized<'a>(
    project: &Project,
    grants: &'a Grants,
    requested: &str,
    reference: &str,
) -> Result<&'a BTreeSet<Permission>> {
    ensure!(project.name == requested, "explicit project is not this session's pinned Project");
    grants.0.get(reference).context("no local mutation grant for that file")
}

pub(super) fn call(project: &Project, grants: &Grants, name: &str, args: &Value) -> Result<Value> {
    if name == STAT {
        let a: Selection = serde_json::from_value(args.clone())
            .map_err(|_| anyhow::anyhow!("expected Project, reference and scope"))?;
        let permits = authorized(project, grants, &a.project, &a.reference)?;
        let asset = assets::resolve_registered(project, &a.reference)
            .context("file is not registered in the pinned Project")?;
        return Ok(json!({"scope":"project","project":project.name,"reference":a.reference,
            "write":permits,"expected":stamp(project,&asset)?}));
    }
    ensure!(name == EDIT, "unknown local file operation");
    let a: Request = serde_json::from_value(args.clone())
        .map_err(|_| anyhow::anyhow!("expected Project, reference, scope, expected state and one typed change"))?;
    let permits = authorized(project, grants, &a.project, &a.reference)?;
    ensure!(permits.contains(&a.change.permission()), "this operation is not granted for that file");
    let asset =
        assets::resolve_registered(project, &a.reference).context("file is not registered in the pinned Project")?;
    ensure!(a.expected == stamp(project, &asset)?, "file changed; review its current state before retrying");
    // one change, which pg undo takes back
    let change = crate::safe::change(crate::safe::By::User, "mcp file edit");
    change.from(&project.name);
    let applied = match a.change {
        Change::Annotate { title, description, tags } => {
            assets::annotate_registered(project, &asset, title.as_deref(), description.as_deref(), tags.as_deref())
        }
        Change::Relocate { destination } => assets::relocate_registered(project, &asset, &destination),
        Change::Revise { text } => {
            ensure!(text.len() <= MAX_TEXT, "UTF-8 replacement exceeds the local text limit");
            assets::revise_text_checked(project, &asset, &text)
        }
    };
    // File and OS paths from I/O errors are not part of the granted view.
    applied.context("file edit not confirmed; check current state, the format, destination and local limits")?;
    Ok(json!({"scope":"project","project":project.name,"reference":a.reference,"status":"applied"}))
}

pub(super) fn tools() -> [Value; 2] {
    let identity = json!({
        "scope":{"type":"string","const":"project"},
        "project":{"type":"string","description":"Exact project pinned when this stdio session was started."},
        "reference":{"type":"string","description":"Exact file: reference, not a text or filesystem path."}
    });
    let mut edit = identity.clone();
    edit["expected"] =
        json!({"type":"string","description":"Copy expected from a fresh pg_file_edit_state for this file."});
    let variant = |operation: &str, fields: Value, required: &[&str]| {
        let mut props = fields;
        props["operation"] = json!({"const":operation});
        let need = std::iter::once("operation").chain(required.iter().copied()).collect::<Vec<_>>();
        json!({"type":"object","additionalProperties":false,"properties":props,"required":need})
    };
    edit["change"] = json!({"oneOf":[
        variant("annotate",json!({"title":{"type":"string"},"description":{"type":"string"},"tags":{"type":"array","items":{"type":"string"}}}),&[]),
        variant("relocate",json!({"destination":{"type":"string","description":"New path within this Project, same format, no overwrite."}}),&["destination"]),
        variant("revise",json!({"text":{"type":"string","description":"Replacement UTF-8 text, retaining the prior revision.","maxLength":MAX_TEXT}}),&["text"])
    ]});
    [
        json!({"name":STAT,"description":"Fetch the expected edit state for an explicitly writable Project file; does not read or return an original.",
            "inputSchema":{"type":"object","properties":identity,"required":["scope","project","reference"],"additionalProperties":false},
            "annotations":{"readOnlyHint":true,"openWorldHint":false}}),
        json!({"name":EDIT,"description":"Apply one separately granted local annotation, relocation or text revision. A changed expected state blocks the edit.",
            "inputSchema":{"type":"object","properties":edit,"required":["scope","project","reference","expected","change"],"additionalProperties":false},
            "annotations":{"readOnlyHint":false,"destructiveHint":true,"openWorldHint":false,"idempotentHint":false}}),
    ]
}
