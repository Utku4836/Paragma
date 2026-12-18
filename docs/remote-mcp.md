# Remote Paragma MCP

The remote service is an opt-in alternative to local `pg mcp`. It is a
separate process with its own grants and storage. It cannot launch commands,
inspect a checkout, read application secrets, change a project binding on
an agent's behalf, or start autonomous jobs. Local stdio and the existing
`pg sync` providers retain their previous behavior.

## Deployment and identity

- Run `pg mcp --remote-config /absolute/path/service.json` on a supported
  host. The process binds a loopback address; place an HTTPS reverse proxy
  in front of `/mcp`, `/replica`, and the protected-resource metadata
  endpoints. Do not expose the loopback socket or credentials directly.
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
- Keep the config, introspection secret, GitHub credential, and random
  32-byte base64-encoded storage key in separate owner-readable files.
  The storage directory must be private. Persist and back up the storage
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
    "repository_token_file": "/run/paragma/github-installation-token",
    "storage_key_file": "/run/paragma/storage-key"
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
        "owner_choice": null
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
3. If there are several authorized destinations, `pg_open` and
   `memory_candidates` return safe aliases, provider labels, repository
   paths, and verified successful sync times in UTC where available. The
   client can ask the owner and offer the configured setup link. Only
   the owner's explicit authenticated setup action may set `owner_choice`
   to an authorized ID. The `bind_memory` MCP tool describes that action;
   it is not itself a grant or an approval. One verified candidate may
   be selected automatically. Recency alone never breaks a tie between
   authorized roots. Unverified repository metadata is not shown.
4. For a device, add a separate client grant with `replicate` enabled for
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
   memory path, status and last successful delivery. `pg sync remote now`
   is a manual diagnostic, not a requirement for open-terminal catch-up.

## Boundaries and recovery

- A project grant never implies a User grant. Owner-only User storage
  must use a different private repository, on the User owner's account and
  with no other verified collaborator. Object contents and lookup
  metadata are authenticated and encrypted with scope-specific keys even
  if the remote repository's visibility changes. Use a separate User
  grant and explicit User tools; `pg_open` may show a short section of
  relevant stated preferences only when `user_context` is independently
  enabled. No owner catalog is copied into the project.
- Replication accepts bounded Markdown records and individually validated
  User notes, not arbitrary attachments, source files, shell commands,
  credentials, transcripts, temporary files, or filesystem links. It
  does not execute any arriving material. Open returns synced project
  rules, recorded goal, active steps and recent eligible decisions; not
  files outside that binding. Remote find currently uses recent synced
  text, not local hybrid ranking. Raw owner records are not preloaded.
- Each write requires the last record revision and a retry identifier.
  Resending the same write is idempotent; a different operation cannot
  overwrite a revision it did not read. The device preserves the local
  edition and puts the conflicting remote revision in a private conflict
  folder reported by status. It does not automatically resolve a conflict
  or propagate deletes. A conflict does not turn a failed transfer into
  a successful overwrite. Archived copies and arbitrary directory trees
  are not treated as incoming notes.
- Disconnecting this device keeps local notes and the provider copy.
  To revoke access, remove or expire the client grant (and revoke the
  issuer's token or GitHub installation as appropriate). Wi-fi loss
  leaves local commands usable and the already-open interface can catch
  up after reconnection. Revocation cannot retrieve information that a
  previously authorized client has already received.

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
