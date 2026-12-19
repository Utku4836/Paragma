//! Bind only to approved identities. An opaque selector is not an authority;
//! a device/MCP client gets a filtered view of precisely one scope grant.
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Candidate {
    pub id: u64,
    pub alias: String,
    /// Safe owner/repo label, never a checkout/credential path or URL.
    pub repository: String,
    pub owner: u64,
    /// ID of the source repository proved by the provider; none for User.
    pub source: Option<u64>,
    /// Only automatic setup is required to use the conventional repository
    /// name. The owner can separately approve another exact verified root.
    #[serde(default)]
    pub automatic: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    pub read: bool,
    pub write: bool,
    pub replicate: bool,
    #[serde(default)]
    pub publish_brief: bool,
    #[serde(default)]
    pub(super) files: super::file_exchange::Grant,
    pub candidates: Vec<Candidate>,
    /// Written through the owner control plane, never by the MCP request.
    pub owner_choice: Option<u64>,
    #[serde(default)]
    pub await_owner: bool,
    pub owner_selected_at: Option<i64>,
}

pub enum Selection<'a> {
    Empty,
    Chosen(&'a Candidate),
    Ask(Vec<&'a Candidate>),
}

/// Provider facts used for setup; the selected path and display labels alone
/// are not evidence of repository identity or permission.
#[derive(Clone, Debug, Deserialize)]
pub struct Repository {
    pub id: u64,
    pub full_name: String,
    pub private: bool,
    pub visibility: String,
    pub fork: bool,
    pub owner: Owner,
    pub permissions: Option<Permissions>,
    pub default_branch: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Owner {
    pub id: u64,
    #[serde(rename = "type")]
    pub kind: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Permissions {
    pub admin: Option<bool>,
    pub push: Option<bool>,
}

pub fn repo_label(name: &str) -> bool {
    let Some((account, repo)) = name.split_once('/') else { return false };
    let safe = |s: &str| {
        (1..=100).contains(&s.len())
            && !s.starts_with('.')
            && !s.ends_with('.')
            && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    };
    safe(account) && safe(repo)
}

impl Binding {
    pub fn verify(&self, owner: u64, source: Option<u64>) -> Result<()> {
        ensure!(owner > 0 && source != Some(0) && self.candidates.len() <= 24, "invalid scope binding");
        ensure!(self.read || !(self.write || self.replicate), "a write or replica grant also requires read");
        ensure!(
            !self.publish_brief || source.is_some() && self.replicate && self.write,
            "only an explicitly authorized writable Project replica can publish context"
        );
        self.files.validate(source.is_some(), self.read, self.write, self.replicate)?;
        let mut ids = std::collections::HashSet::new();
        for candidate in &self.candidates {
            ensure!(
                candidate.id > 0 && candidate.owner == owner && candidate.source == source && ids.insert(candidate.id),
                "candidate is not verified for this scope"
            );
            ensure!(repo_label(&candidate.repository), "invalid safe repository label");
            ensure!(
                (1..=60).contains(&candidate.alias.chars().count())
                    && candidate.alias.chars().all(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_' | '.'))
                    && candidate.alias.trim() == candidate.alias,
                "invalid candidate alias"
            );
        }
        if let Some(id) = self.owner_choice {
            ensure!(
                ids.contains(&id) && (!self.await_owner || self.owner_selected_at.is_some_and(|t| t > 0)),
                "owner choice is no longer authorized"
            );
        }
        Ok(())
    }

    pub fn pick(&self) -> Selection<'_> {
        match self.owner_choice.and_then(|id| self.candidates.iter().find(|r| r.id == id)) {
            Some(candidate) => Selection::Chosen(candidate),
            None => match self.candidates.as_slice() {
                [] => Selection::Empty,
                [only] if !self.await_owner => Selection::Chosen(only),
                candidates => Selection::Ask(candidates.iter().collect()),
            },
        }
    }
}

fn same_identity(repository: &Repository, expected_id: u64, expected_label: &str) -> bool {
    expected_id > 0
        && repository.id == expected_id
        && repo_label(&repository.full_name)
        && repository.full_name.eq_ignore_ascii_case(expected_label)
}

fn is_private_destination(repository: &Repository, candidate: &Candidate) -> bool {
    same_identity(repository, candidate.id, &candidate.repository)
        && repository.private
        && repository.visibility == "private"
        && !repository.fork
        && repository.owner.id == candidate.owner
}

/// The provider must read both repository identities and a binding marker
/// from the approved target, and verify its credential separately, before
/// activating it. The marker is created by the owner setup step, not
/// inferred from the repository name.
pub fn verify_project_identity(
    candidate: &Candidate,
    source: &Repository,
    expected_source_label: &str,
    destination: &Repository,
    marker_source: u64,
    marker_destination: u64,
) -> Result<()> {
    let id = candidate.source.filter(|id| *id > 0);
    ensure!(
        id.is_some_and(|id| same_identity(source, id, expected_source_label)) && !source.fork,
        "source identity does not match the linked repository"
    );
    ensure!(source.owner.id == candidate.owner, "the source belongs to a different account or organization");
    ensure!(
        is_private_destination(destination, candidate) && destination.id != source.id,
        "memory destination is not the approved private repository"
    );
    ensure!(
        !candidate.automatic || destination.full_name.eq_ignore_ascii_case(&format!("{}-memory", source.full_name)),
        "the automatic destination name does not match the verified linked source"
    );
    ensure!(
        marker_source == source.id && marker_destination == destination.id,
        "the destination does not contain a matching approved binding marker"
    );
    Ok(())
}

/// The provider must supply a complete collaborator listing from the private
/// personal-owned repository. No organization/team inherits User authority.
pub fn verify_user(candidate: &Candidate, destination: &Repository, collaborators: &[u64]) -> Result<()> {
    ensure!(
        candidate.source.is_none()
            && is_private_destination(destination, candidate)
            && destination.owner.kind == "User"
            && destination.permissions.as_ref().is_some_and(|p| p.admin == Some(true) && p.push == Some(true))
            && collaborators == [candidate.owner],
        "User requires a separate, verified owner-only private repository"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn candidate(id: u64, repo: &str, source: Option<u64>) -> Candidate {
        Candidate { id, alias: String::from("Warehouse"), repository: repo.into(), owner: 3, source, automatic: true }
    }
    fn repo(id: u64, label: &str, private: bool) -> Repository {
        Repository {
            id,
            full_name: label.into(),
            private,
            visibility: if private { "private" } else { "public" }.into(),
            fork: false,
            owner: Owner { id: 3, kind: "User".into() },
            permissions: Some(Permissions { admin: Some(true), push: Some(true) }),
            default_branch: Some("main".into()),
        }
    }
    #[test]
    fn selection_never_uses_recency_to_choose_among_multiple_approved_roots() {
        let mut binding = Binding {
            read: true,
            write: true,
            replicate: false,
            publish_brief: false,
            files: Default::default(),
            candidates: vec![],
            owner_choice: None,
            await_owner: false,
            owner_selected_at: None,
        };
        assert!(matches!(binding.pick(), Selection::Empty));
        binding.candidates.push(candidate(8, "demo/Atlas-memory", Some(12)));
        assert!(matches!(binding.pick(), Selection::Chosen(c) if c.id == 8));
        binding.candidates.push(candidate(9, "demo/Atlas-copy", Some(12)));
        binding.verify(3, Some(12)).unwrap();
        assert!(matches!(binding.pick(), Selection::Ask(found) if found.len() == 2));
        binding.owner_choice = Some(9);
        assert!(matches!(binding.pick(), Selection::Chosen(c) if c.id == 9));
        binding.candidates.pop();
        assert!(binding.verify(3, Some(12)).is_err());
    }
    #[test]
    fn provider_facts_support_project_identity_and_separate_personal_owner_only_storage() {
        let source = repo(12, "demo/Atlas", false);
        let dest = repo(8, "demo/Atlas-memory", true);
        verify_project_identity(&candidate(8, "demo/Atlas-memory", Some(12)), &source, "Demo/Atlas", &dest, 12, 8)
            .unwrap();
        let mut personal = repo(16, "demo/Owner-vault", true);
        let user = candidate(16, "demo/Owner-vault", None);
        verify_user(&user, &personal, &[3]).unwrap();
        assert!(verify_user(&user, &personal, &[3, 5]).is_err());
        personal.permissions = None;
        assert!(verify_user(&user, &personal, &[3]).is_err());
        personal.permissions = Some(Permissions { admin: Some(true), push: Some(false) });
        assert!(verify_user(&user, &personal, &[3]).is_err());
        assert!(
            verify_project_identity(&candidate(8, "demo/Atlas-memory", Some(12)), &source, "Demo/Atlas", &dest, 14, 8)
                .is_err()
        );
    }
}
