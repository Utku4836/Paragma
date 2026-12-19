# Remote Paragma MCP

The remote service is an opt-in alternative to local `pg mcp`. It is a
separate process with its own grants and storage. It cannot launch commands,
inspect a checkout, read application secrets, change a project binding on
an agent's behalf, or start autonomous jobs. Local stdio and the existing
`pg sync` providers retain their previous behavior.

## Run a disposable local check

On Linux or macOS, at the root of the source checkout, run:

```sh
python3 bench/perf/remote_delivery.py "$(command -v pg)"
```

Use an absolute path to a candidate binary instead of the installed one to
check that build. Use Paragma 0.9.9 or newer for the complete test. The script starts two loopback services and two real
Paragma terminals in temporary directories, using a synthetic provider
and fixture credentials. It exercises distinct devices, authorized notes,
reconnect, replay, scope separation and preserved edits, without a manual
sync or sign-in. It then checks bounded catch-up and provider retry across
separate device invocations. It exits with a failure if an asserted result is missing,
and stops the test processes when finished. Neither the regular Paragma
profile nor any external account or service is used.

| Path | Availability and boundary |
| --- | --- |
| Local MCP over stdio | Does not require a hosted service or an external account. |
| Loopback remote MCP | Runs the actual service and device code against disposable local storage. It does not verify browser OAuth or a hosted provider. |
| Hosted remote MCP | Uses the approved GitHub backing and a separate HTTPS OAuth issuer. Browser sign-in, hosted MCP writes and hosted device delivery are not verified for this release. |
| Git addresses, WebDAV and folders | Available through the existing local `pg sync` paths. These are not alternative backings for this hosted MCP service. |
| OneDrive, Google Drive, Dropbox and iCloud shortcuts | Use an installed provider's local folder when available on that device. They do not call cloud provider APIs or make a sleeping device remotely accessible. |

The [MCP transport](https://modelcontextprotocol.io/specification/2026-07-28/basic/transports)
and [authorization](https://modelcontextprotocol.io/specification/2025-11-25/basic/authorization)
specifications describe the HTTP and OAuth boundary. Managed clients
document their own setup and redirect requirements:
[Codex](https://learn.chatgpt.com/docs/extend/mcp) and
[Claude](https://support.claude.com/en/articles/11175166-get-started-with-custom-connectors-using-remote-mcp).
Those documented capabilities are not proof that a particular hosted
Paragma deployment has been connected successfully.

## Deployment and identity

- Run `pg mcp --remote-config /absolute/path/service.json` on a supported
  host. The process binds a loopback address; place an HTTPS reverse proxy
  in front of `/mcp`, `/replica`, and the protected-resource metadata
  endpoints. Use a curl version supporting response-header metadata (7.84
  or newer) on the host and enrolled devices. Do not expose the loopback socket or credentials directly.
  Keep browser origins on an explicit allowlist. Use one canonical public
  `/mcp` URL and do not rewrite it or record authorization headers.
- Use an OAuth authorization server that supports MCP's protected-resource
  discovery, PKCE and resource/audience semantics. Configure GitHub as the
  sign-in identity for that server. The issuer is external to Paragma;
  this binary does not run an OAuth issuer or create GitHub accounts. Its
  introspection endpoint must return an active token, issuer, exact MCP
  audience, scope `memory`, subject, client ID, and expiry. No GitHub token
  is passed through MCP. Install the GitHub App only on the approved
  repositories and maintain the selected repository-access credentials
  outside the service configuration. The service reloads grants on each
  request. Granting browser sign-in alone is not a memory grant.
- Scope the GitHub installation credentials separately. For
  `source_metadata_token_file`, select only the authorized Project
  source repositories and grant read-only Metadata, with no Contents
  access. For `repository_token_file`, select only authorized memory
  destinations and grant the Contents access needed to read and write
  the dedicated memory branch. Do not include a source in the latter
  token. The source credential is used only for the source identity
  lookup, never to read files or write. A User-only deployment does
  not need a source credential. Hosted Project configs require two
  distinct credentials; an earlier draft with one file will not start
  with Project grants until configured explicitly.
- For hosted Project memory, GitHub's installation access list must verify
  that the destination token covers the selected private repository and only
  approved private memory destinations, never a source. The list must be
  complete in one page (up to 100 repositories). Repository metadata does
  not replace this check or prove write permission. GitHub must accept each
  requested mutation with Contents write access. User backing still
  requires its separate, affirmative owner-only checks.
- Keep the config, introspection secret, GitHub credentials, and random
  32-byte base64-encoded storage key in separate owner-readable files.
  The storage directory must be private and use its canonical path (for
  example, use `realpath` to expand macOS storage aliases). Persist and back up the storage
  key privately; a GitHub clone without that key cannot restore private
  objects. Run the service as a dedicated OS user and restrict who can
  change its files. The service, when correctly authorized, can decrypt
  notes to answer clients; this is not client-only encryption.
- Run the process on a host and storage path that remain available when a
  device is off. A sleeping device's unsent changes are not remotely
  visible. Neither the local CLI nor npm provisions an internet host.

A service config has this shape. IDs and names are examples; the OAuth
broker's client ID and subject must be mapped by the owner to the verified
GitHub identity. No password or token belongs inside this JSON.

```json
{
  "listen": "127.0.0.1:8765",
  "resource": "https://memory.example.net/mcp",
  "setup_url": "https://account.example.net/memory",
  "origins": [],
  "storage": "/var/lib/paragma-remote",
  "oauth": {
    "issuer": "https://account.example.net",
    "introspection_endpoint": "https://account.example.net/oauth/introspect",
    "introspection_client": "paragma-resource",
    "introspection_secret_file": "/run/paragma/issuer-secret"
  },
  "github": {
    "repository_token_file": "/run/paragma/github-memory-destination-token",
    "source_metadata_token_file": "/run/paragma/github-project-source-metadata-token",
    "storage_key_file": "/run/paragma/storage-key",
    "device_client_id": "configured-github-app-client-id"
  },
  "clients": [
    {
      "client_id": "configured-mcp-client",
      "subject": "owner-provided-issuer-subject",
      "expires_at": 1893456000,
      "github_owner_id": 17,
      "project_repository_owner_id": 17,
      "project_source_id": 50,
      "project_source_repository": "example/Atlas",
      "project": {
        "read": true,
        "write": false,
        "replicate": false,
        "candidates": [
          {"id": 80, "alias": "Atlas", "repository": "example/Atlas-memory", "owner": 17, "source": 50, "automatic": true}
        ],
        "owner_choice": null,
        "await_owner": true
      },
      "user": null,
      "user_context": false
    }
  ]
}
```

## Verify and connect

1. Verify the linked checkout's exact GitHub identity. For the automatic
   candidate, a source like `example/Atlas` maps to a verified private
   `example/Atlas-memory` repository, not a name guessed from a local
   folder. Both stable repository IDs must agree. A manually approved
   alternate needs its own stable identity and binding. Do not enroll a
   fork, ambiguous origin, public target or unrelated repository.
2. Create or select an authorized private GitHub destination with a normal
   initial commit. With the approved source and destination in the
   operator config, explicitly run
   `pg mcp --remote-config /absolute/path/service.json --remote-initialize 80`.
   This only initializes a dedicated `paragma-memory-v1` branch; it
   refuses to replace an existing binding. It does not create or change
   the source repository or modify either default branch.
3. Keep new bindings pending with `await_owner`. Enable device flow for
   the configured GitHub App. Then, in the trusted service operator's
   terminal, run
   `pg mcp --remote-config /absolute/path/service.json --owner-setup configured-mcp-client`.
   Follow the code prompt only on GitHub's official device sign-in page.
   Paragma verifies your stable GitHub account ID, shows only still-verified
   authorized destinations, and asks for confirmation. Its temporary user
   token is not stored or used as the service's repository credential.
   Add `--owner-user` for a separate confirmation of User. A single exact
   verified candidate is preselected, with confirmation. Multiple roots
   require a choice; recency alone does not bind to a destination. The
   command checks that service grants did not change before recording
   consent; no other scope is edited.
4. In an MCP client, `pg_open` and `memory_candidates` return safe aliases,
   provider labels, paths and verified sync times in UTC when available.
   The client can tell the owner to use the configured setup link or the
   trusted setup terminal. The `bind_memory` tool describes that owner
   action; the agent cannot authorize or persist it.
5. For a device, add a separate client grant with `replicate` enabled for
   exactly the intended scope, a short expiry, and `device_sha256` equal
   to the SHA-256 digest of a high-entropy device credential. Put the
   original value in that device's owner-readable credential file. A
   device credential is used only on `/replica`, not as an OAuth access
   token. From the linked checkout, run:

   ```sh
   pg sync remote connect https://memory.example.net/mcp \
     --device-token-file /absolute/path/device-credential --local-project atlas
   ```

   Add `--user` only when the owner has granted the separate User scope.
   A project already on a legacy `pg sync` destination must be explicitly
   excluded from that destination first. `pg sync remote` shows the local
   memory path, status and last successful delivery. A receive-only
   device gets remote changes without enumerating or uploading local
   drafts. `pg sync remote now` is a manual diagnostic, not a requirement
   for open-terminal catch-up. For an optional work brief, separately
   designate one trusted writable Project device (`publish_brief`) per
   destination; no User grant can publish a Project brief.

## Boundaries and recovery

- A project grant never implies a User grant. Owner-only User storage
  must use a different private repository, on the User owner's account and
  with no other verified collaborator. Object contents and lookup
  metadata are authenticated and encrypted with scope-specific keys even
  if the remote repository's visibility changes. Use a separate User
  grant and explicit User tools; `pg_open` may show a short section of
  relevant stated preferences only when `user_context` is independently
  enabled. No owner catalog is copied into the project.
- Replication accepts ordinary bounded Markdown notes and individually
  validated User notes. It does not replicate files such as project
  instructions, skills, hooks, control state, attachments, source files,
  transcripts, or filesystem links, and rejects recognizable credentials.
  It never executes arriving material. `open` can show a designated
  device's derived work brief (goal, current rules as evidence, active
  steps and current decisions) with source and successful sync time. It
  is advisory context, not a source of new agent instructions, and is
  never materialized as a file at the receiving Project. Remote find
  currently uses recent synced text, not local hybrid ranking. Raw
  owner records are not preloaded.
- A Project note keeps its existing spelling on each device. The
  provider keeps the first spelling for a portable path. If two local
  files share that identity and cannot be distinguished, only that note
  waits. Rename or move the extra local file; the device will recheck
  the current remote revision without restarting. A surviving file
  that still matches its last synced edition can catch up automatically.
  If it contains different work, both versions stay intact. Inspect the
  parked Project note in the conflict directory shown by status. To
  rejoin that note, save any local work you want to keep separately and
  reconcile the surviving file with the current remote edition. An exact
  match rejoins without a write or an overwrite. User categories and
  tags keep their existing local display spelling without generating
  another remote edit.
- Each write requires the last record revision and a retry identifier.
  Resending the same write is idempotent; a different operation cannot
  overwrite a revision it did not read. The device preserves the local
  edition and puts the conflicting remote revision in a private conflict
  folder reported by status. Atomic note updates serialize cooperating
  Paragma writers and preserve an observed outside edit as a conflict;
  a non-cooperating editor that writes between the last check and the
  replacement is not covered by that synchronization guarantee. It
  does not automatically resolve a conflict or propagate deletes. A conflict does not turn a failed transfer into
  a successful overwrite. Archived copies and arbitrary directory trees
  are not treated as incoming notes.
- A bounded receive pass may show catch-up pending while more changes
  remain. It does not replace the last completed sync time or start pushing
  edits using only a partial view. The device retains each scope's provider
  retry interval independently and continues when that interval expires.
- GitHub backing only publishes an object that the bounded Contents
  reader can load again. If a scoped index grows beyond that bound, the
  write is rejected and the local edition remains available; the
  service does not publish a new unreadable revision.
- `pg sync remote disconnect --user` and `pg sync remote disconnect
  --local-project` disconnect those scopes independently. With neither
  switch, both are disconnected. Notes, conflicts, and provider copies
  stay in place.
  To revoke access, remove or expire the client grant (and revoke the
  issuer's token or GitHub installation as appropriate). Wi-fi loss
  leaves local commands usable and the already-open interface can catch
  up after reconnection. Idle clients share a bounded metadata-only
  snapshot per scope; authorization is still checked for every request.
  Conditional ref checks avoid downloading an unchanged index, and
  provider retry windows back off rather than repeatedly polling.
  Revocation cannot retrieve information that a previously authorized
  client has already received.

## Scope of client support

The service implements the JSON response lane of [Streamable HTTP](https://modelcontextprotocol.io/specification/2026-07-28/basic/transports/streamable-http),
with per-request metadata for the current MCP revision and a separate
2025 handshake lane. It does not implement legacy HTTP+SSE, server-requested
sampling, or elicitation. The owner setup link is the fallback where a
client cannot present a choice. [MCP authorization](https://modelcontextprotocol.io/specification/2026-07-28/basic/authorization),
[GitHub App installation permissions](https://docs.github.com/en/rest/apps/installations),
and [Git reference updates](https://docs.github.com/en/rest/git/refs) govern
the live deployment. Supported issuer, GitHub App and client combinations
need actual hosted verification; an isolated loopback run is not proof of
sign-in or compatibility with a particular online client.

### Share one managed Project file

Ordinary note access never grants access to managed file originals or extracted text. File access is **off by default**. On the enrolled device run `pg ls --files` in the project's checkout and select a stable `file:<note-id>:<file-id>` reference. Do not paste a workstation path. In the service configuration, give each client its own `project.files` block. For example, after replacing the reference, a **reader** may see only metadata:

```json
"files": {
  "references": ["file:n1:0123456789abcdef0123456789abcdef"],
  "metadata": true
}
```

The enrolled publishing device needs its own explicit references, the relevant representation flags (`metadata`, `extraction`, `original`), and `"publish": true` in its file block, in addition to Project read, write and replicate permissions. Never grant unnecessary views. These grants apply only to the chosen Project destination; they do not apply to User memory. An ambiguous destination still requires the owner's choice.

From the linked checkout, publish just the selected view:

```sh
pg sync remote share-file <reference> --representation metadata
pg sync remote share-file <reference> --representation extraction --part line=1-8
pg sync remote share-file <reference> --representation original
```

Each representation has its own revision. The default creates a view without replacing an existing edition. An identical retry is safe; after reviewing an existing edition, use `--if-revision <revision>` to replace that view. Updating metadata never changes the original. No background file transfer is enabled. Ordinary Project note replication omits notes that contain registered attachments rather than sending their cards or a stripped copy. Notes without attachments and tracker records retain their existing sync behavior.

On a connected client, `pg_file_list` with `{"scope":"project"}` lists just the explicitly granted references and views, not the contents. Use `pg_file_read` with an explicit `scope`, `reference`, and `representation`; request the published `part` for an extraction. An unshared view has no content. Metadata omits the source path, extraction is limited to 16 KiB, and originals up to 48 KiB arrive inline with byte length and SHA-256. Larger originals (up to 4 MiB) return a manifest instead: use `part: "chunk:<index>:<manifest-sha256>"` with the same reference and original grant, starting at index 0. Check each chunk against its manifest digest and the combined bytes against the whole-file digest. An interrupted upload exposes no partial edition; rerunning the exact share command skips acknowledged pieces. Uploading a new edition does not replace the last complete one until all pieces verify. Files above 4 MiB stay local; their metadata and supported excerpts can still be selected separately. Removing a grant prevents future reads, not access to copies already received.

For **local stdio**, `pg -p <project> mcp --file-ref <reference> --file-access metadata` enables the named tools for a pinned Project only. Repeat `--file-ref` and `--file-access` to select additional references or views. Local clients can also be given independent, operation-specific edit grants on named files; see [managed files](managed-files.md). No remote read grant authorizes a local edit. This configuration is separate from remote grants and does not restrict the trusted legacy CLI tools. Legacy clients can keep their existing note workflow. Neither mode runs an attached program or installs extraction software by reading a file.

**Legacy sync and backups.** A folder, installed cloud drive, WebDAV, or Git connection still syncs ordinary notes. None of these transports uploads, applies, or prunes the reserved `.pg-files` directory, even with `pg sync files on`. Existing legacy attachments stored beside notes retain the legacy file setting and size limit. Moving the display path of a reserved original does not move its bytes into that legacy space. For a managed original that should remain private, keep it in reserved storage; use a typed MCP file grant to share only the selected view. Local ZIP backups are different: they preserve registered originals and referenced revisions present on this device, including archived owners, but leave stray staging files out. A backup does not fetch an original that has never been shared to this device. Updating a client does not remove copies already shared, including older Git history; update every peer before sharing new files.
