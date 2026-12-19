# Paragma field guide

[Overview](README.md) · [Agent setup](INSTALL.md) · [Hooks](#hooks) · [MCP](#mcp) · [Terminal](#terminal) · [Skills](#project-skills) · [Commands](#commands) · [Data controls](#data-controls) · [Sync](#sync-and-backups) · [Internals](#internals) · [Build](#building-from-source)

## Connect your agent

Run `pg setup` in a terminal. Choose an agent, then choose **every conversation**, **this folder**, or a conversation from the agent's history. Selecting a past conversation sets up its working folder. Other chats in that folder can read the same instructions.

| Agent | Global instructions | Folder instructions |
| --- | --- | --- |
| Claude Code | `~/.claude/CLAUDE.md` | `CLAUDE.md` |
| Codex | `~/.codex/AGENTS.md` | `AGENTS.md` |
| Antigravity | `~/.gemini/AGENTS.md` | `AGENTS.md` |
| OpenCode | `~/.config/opencode/AGENTS.md` | `AGENTS.md` |

For scripts, `pg setup codex --global` and `pg setup claude --dir .` select a scope explicitly. `pg setup all --global` applies to all supported agents. Review the path printed by setup. Start a new chat to load the instructions.

- **Inspect first.** `pg setup --list` shows global connections. `pg setup guide` prints a guide, as does `pg setup` without a terminal. Older releases may require `pg setup --help`.
- **Explore a topic.** `pg setup hooks`, `pg setup mcp`, `pg setup autonomy`, `pg setup import` and `pg setup sync` print help without changing settings. Claude Code and Codex can run hooks automatically.
- **Upgrade.** The first CLI command after an update refreshes managed instructions, hooks and MCP entries while preserving user additions. `pg setup --update` runs the refresh explicitly. Check the project with `pg doctor`.
- **Install without npm.** Download the executable for your platform from [Releases](https://github.com/Utku4836/Paragma/releases), check it against `SHA256SUMS`, put it on your `PATH` and run `pg setup`. The npm installer checks the executable too. If npm skips its install script, the first `pg` invocation can fetch the binary.

## Hooks

Claude Code and Codex can load a project brief at session start. The brief is local context for that opening, never a new chat message. Subsequent edits and checks can leave project-local observations but cannot send a message, ask a question, block the edit or save a handoff. Use `pg run`, `pg find` or `pg open` when you want the evidence. Retries with native delivery IDs are deduplicated within the latest 1,024 receipts in that project. Clients without IDs do not guarantee replay detection.

Choose a folder or global scope in `pg setup`. Use `pg setup hooks` to see the commands for both scopes. In Codex, review the hooks with `/hooks`. If a folder belongs to multiple projects, the hook stays silent rather than guessing; run `pg -p <project> open` for the one you intend. Native hooks also stay silent when the profile has more than 256 linked folder entries; explicit commands still work. `pg doctor --hooks` shows the last observed client event and local timing, not prompt text or file contents. Hooks and the MCP server work independently.

## MCP

A client that can start a local stdio server can run `pg mcp`. To register it, use the MCP screen in `pg setup` or run `pg setup codex --mcp`. Substitute the app ID from the guide. Use `--no-mcp` to remove a registration. Choose a single server per app if you also use a [bundled plugin](INSTALL.md#install-a-bundled-server).

Start the server in a linked folder or use `pg --project shop mcp`. Restart the client and check for `pg_open`. If hooks already supply the brief, the server omits the duplicate. All tools accept `project` and `budget`. A call can target another project, while the prompt list stays with the project selected at startup.

| Task | Tool | Example arguments |
| --- | --- | --- |
| Get a brief | `pg_open` | `{"project":"shop"}` |
| Look for a past failure | `pg_find` | `{"query":"refund window","budget":500}` |
| Reopen a result by ID | `pg_read` | `{"target":"e1"}` |
| Get setup help | `pg` | `{"args":["setup","guide"]}` |

The development branch also exposes project skills through `prompts/list` and `prompts/get`. `pg_find` returns text and, for compatible clients, `structuredContent.matches` for records visible within the text budget. Independent requests can run in parallel. See [ordered calls](#ordered-calls) for dependencies.

Without hooks, a connected server checks the selected project for background work every 20 seconds. It respects permissions, pause and the per-project lock. Turning autonomy off stops model work. Lookups still maintain local indexes and usage history. The server advertises read-only hints for find, read and ls only with autonomy off.

## Terminal

Run `pg` on its own. You and your agents share the same project files. Changes from active agents appear while you work.

| View | What to do |
| --- | --- |
| Home | Review the goal, version progress, upcoming notes, active agents, sync state and handoff. Drag a divider to resize a pane. |
| Notes | Follow backlinks, drag a note to another folder or drop a file into the window to attach it. If the file has changed, keep the draft and merge the edits or choose a version. A successful save uses the exact text written as the next comparison point. |
| Plan | Track open, deferred and completed steps. Prefix a step with a version such as `0.8.0` to group it under that version. |
| Files | Select a PDF, image or other attachment to inspect its card. **Enter** opens the copy; **g** takes you to its note. |
| Agents and Activity | Check who took a step, leave a message and inspect the full entry for a change. In Activity, **w** summarizes agent writes from the past 14 days. **r** drafts release notes from completed steps for the latest version worked on. **c** copies the full text; neither view publishes anything. |
| Sync and Setup | Manage backups, resolve conflicts and adjust agent connections, hooks and servers. |

The same text tabs and Home layout stay in place as the terminal grows.
Narrow terminals shorten the tab names. The page header shows actions for
the current view, all available without an icon font.

**Ctrl+K** opens the command and note picker. **/** searches memory. In the editor use **Ctrl+D** for today's date, **Ctrl+T** for a table, **Tab** to move between cells, **Ctrl+Enter** for a to-do and `[[` for note links. The editor supports tabs, clipboard operations, selection, undo and find.

Set `theme` in `~/.paragma/config.toml` for a light or dark terminal. Use `icons = "nerd"` if your font supports Nerd Font glyphs and the terminal shows fallback shapes.

### Notes and files across projects

Each project has its own notes, plan, attachments and skills. Switch projects in **Projects** or use `pg --project <name> find "<topic>"`. To look across projects, use `pg find "<topic>" --all`.

In **Notes** (**3**), press **n** to write a new note or **N** to create a folder. **Enter** edits a note and **→** reads it. **Ctrl+P** switches between writing and reading. Use **Ctrl+G** to browse without losing the current draft, **Ctrl+PgUp/PgDn** to change tabs, and **Ctrl+S** to save. The library stays beside the editor on wide terminals; **Ctrl+B** hides or shows it. On smaller screens, opening a note uses the whole width.

Press **l** on a note to follow outgoing links or backlinks. Markdown remains on disk: Obsidian-style `[[path#heading|label]]` displays the label and opens the linked note. The picker recognizes YAML `aliases` too. Attach PDFs, images and Office files to keep the originals alongside the note. Paragma can read a Word section, an Excel range or a PowerPoint slide individually. [File and task commands](#write-and-maintain-memory)

### Local attachment previews

Use `pg read --attachment <file>` for an explicitly selected file in the
current working directory or the current project's notes. `#8-20` selects
lines of UTF-8 source text; Paragma displays it without executing it. PDF text
uses an installed local `pdftotext` executable (`#2-4` selects pages).
PNG/JPEG open as dimensions; `#ocr` or `#ocr:tur+eng` explicitly requests
OCR using installed Tesseract and its language packs. These are optional
local tools: Paragma does not download them, upload the attachment to a
model, or OCR scanned PDF pages automatically. PCM WAV previews give
channels, duration and sample rate, not transcription. Inputs and tool
output are bounded. A preview leaves the original unchanged and does not
start background analysis or model work.

### User

Press **0** or select **User** to open its private terminal view. Use **/** to
find a note, **Enter** to open it, **n** to add, and **r** to set its display
name. The default is User; the display name never changes the scope or folder.
For scripted use, `pg personal name "My notes"` changes the same label.

Use the owner-local User scope when the task calls for a particular fact or
preference. User is one private folder, separate from your projects, with
individual Markdown notes and category folders. It is available from any
working directory. A project may still have its own note named `user`.

```sh
pg write --user "Prefer concise headings" --source "Owner feedback" --category "Writing/Reviews"
pg find --user "headings"
pg read --user p1
pg ls --user
pg write --user --file feedback.md --title "Writing notes" --source "Owner-selected note"
pg write --user p1 "Prefer descriptive headings" --source "Owner correction"
pg mv --user p1 "Writing/Guides"
pg rm --user p1
```

Look up only the relevant current information and change it only at the
owner's request. User is not added to project briefs, indexes, model
requests, project sync, project backups or project MCP. An agent that
reads it explicitly must still honor its existing outbound permissions.
This is a Paragma scope boundary, not an OS permission boundary for clients
that already have local filesystem or shell access. For a private backup,
include the whole `user/` folder and keep its manifest and notes together.
Remove an entry with `pg rm --user`; this does not remove old copies you
made or the detached legacy file. Treat note IDs as stable, not the
underlying storage filenames. Optional titles make notes easier to scan.
Keep credentials out of User. Use `pg personal category` and
`pg personal tag` for the existing label-management commands. User file
imports read a chosen Markdown or plain-text file below the working folder,
without attaching, copying or uploading the original file.

The first explicit User edit imports the existing `preferences.md` once.
Opening or searching User before that is read-only. The original file is
left byte-for-byte unchanged. It is a detached rollback copy, not a second
source of current records. `pg personal` remains a compatibility alias to
the same current store, including its label and legacy-note commands.
Older binaries cannot read updates in `user/` and may still show the old
short cue from their legacy file. For a mixed-version setup, use separate
data homes rather than editing both stores. New briefs never show the
legacy note; use `pg personal cue` to read it explicitly.

Checkout-based code and document search excludes the active Paragma data
tree, even when a custom data home sits inside a checkout. Project notes
otherwise continue to work in their own scope.

`pg find --contains refund_` adds up to three literal matches in qualified
symbol names in one project. It does not change the default query policy.

`pg find --why "<topic>"` names the project, record date when present,
origin, status and observed ranking signals for the results it shows.
Word or glossary matches and meaning matches are search evidence, not
proof a record is true. A replaced decision is history; open its source
with `pg read <id>`. Possible conflicts are two nearby decisions in the
same project that appear to differ, not a ruling about which to apply.
Project scope stays explicit and User remains a separate local
lookup.

### Project skills

When a test fails again, Paragma looks for a matching fix. If the same problem keeps coming back, it can suggest saving a skill. An agent can also write a skill for a routine task such as publishing a release.

Each project has a `<project>-skills/` folder. Keep one procedure per file, grouped by topic. Record when to use it, the steps, the pitfalls and how to verify the result. Link to the original error or test so the next agent can check the reasoning.

The project brief lists skills. `pg find` searches them with other notes, and `pg skill <name>` opens the full procedure.

Failed tests and builds can suggest a matching project skill through
an explicit `pg run`. A quiet hook does not deliver the suggestion or mark it seen. Open the named skill with `pg read`, check that
its trigger fits, then rerun the original check after any change. A
suggestion is not a repair or a passing test. The same skill revision is not
repeated in the same conversation, and skills in other projects are not
suggested by this path. When no skill matches, use `pg find` to look for a
known fix. `pg skill repair` explains the workflow.

## Commands

Run `pg <command> --help` for every option. The built-in guides `pg skill coding`, `pg skill projects`, `pg skill knowledge` and `pg skill maintenance` are also available under `~/.paragma/skills/`.

### Start and hand off work

```sh
pg open shop --goal "Move refunds" --step "Add the client" --step "Migrate refunds"
pg steps
pg steps --take 1
pg write --tell "I am changing refund.go"
pg finish "Client tests pass; migrate refunds next" --done 1
```

Later chats run `pg open`. Use `pg steps --edit 2 "Migrate refunds and verify totals"` to clarify a step. Use `--defer` to postpone, `--resume` to bring it back or `--drop` for work you no longer plan to do. Each conversation has its own handoff. A second `pg finish` in the same conversation updates it.

### Inspect a change

```sh
pg find "refund window"
pg read payments/refund.go#Refund
pg read Refund
pg ls --code
pg ls --changed
pg run -- go test ./...
```

`pg run` compares failures against previous runs, flags flaky tests and brings up recorded fixes. `pg run --json -- go test ./...` gives scripts a structured result. Supported output formats include Cargo, pytest, unittest, Node, Jest, Vitest, Mocha and .NET. Counts depend on what each runner reports.

To report skill use, open the full current project skill in this conversation, then run `pg run --used-skill <full-skill-path> -- <check>` after applying the relevant steps. Activity distinguishes a suggestion, an observed full open, and caller-reported use linked to a recorded command-reported pass. A changed checkout or skill revision, a generic command exit with no passing output, or an open in another conversation does not qualify. This records the caller's report and the command's output; it is not proof that tests ran, the skill was applied, or it caused the result.

Use `pg finish` only when the owner requests a handoff. Compaction, leaving
or reopening a project can show its recent activity, but never creates a
handoff. Project hooks do not read raw conversation files or forward user
prompts. For a transcript or memory export you intentionally choose, use
the explicit `pg doctor --facts-from <file>` preview.

For a stricter handoff, tag a step with `[branch:feature/refund]` and use `pg steps --branch` (or supply a name). Untagged steps stay visible with their original numbers. `pg finish "verified" --done 2 --check` requires passing tests from this conversation since the last handoff, unchanged Git snapshots and matching branch tags. A checked handoff needs a fresh `pg run`; old results and observations collected only after a shell command do not count. The Git-visible files, index, branch and commit are sampled before and after testing and checked again at handoff. Testing and handoff must start in the same linked Git worktree (its subdirectories are fine). This does not make the checkout immutable or cover ignored files. Keep generated reports in a Git-ignored location. `pg run --report results.xml -- pytest --junitxml=results.xml` requires a fresh JUnit XML or SARIF 2.1.0 file below the working directory (16 MiB max). Missing, stale or invalid reports, failed cases or active SARIF errors turn exit 0 into 1. Diagnostics alone do not count as tests. Large slowdowns versus at least three comparable runs are hints, not failures. `pg ls --changed` shows structural edits and moves; historical failures are suggestions, not coverage.

### Write and maintain memory

`pg write --help` groups options by task. For notes, writing the path and body again replaces the body. Use `--append` to add text.

```sh
pg write payments/provider "Use the sandbox for local tests."
pg write payments/provider --append "Use the mock on CI."
pg write payments/checklist --file notes.md
pg write --rule "Store money as integer cents." --group Money
pg write --decision "Count from delivery" --why "The return period starts on receipt"
pg write --error "Refund one day short" --cause "Used the order date" --fix "Count from delivery"
pg ls --due
pg ls --todo
```

- **Decisions and rules.** `--alternatives` captures options considered for a decision. `--supersedes d1` keeps a previous decision's history. `pg write --confirm e1` marks an older record as checked against current code. Substitute your IDs throughout.
- **Files and dates.** `pg write money/budget --file budget.xlsx --attach` keeps the file. Read a range with `pg read 'budget.xlsx#Sheet1!A1:D9'`. Set a reminder with `pg write money/budget --due +7d` or clear it with `--due none`.
- **Tables and tasks.** `--table` supports `add`, `sort` and `sum`. Pick a heading with `--under`. Check a task with `pg write --check n4.2` or reopen it with `--uncheck`.
- **Questions.** `pg write --ask "Which address goes on invoices?"` keeps the question in the brief until `pg write --answer 1 "The registered office"`. Use `--answers` with a JSON file for several replies.
- **Housekeeping.** `pg ls` lists projects or notes. `pg mv` moves and renames. `pg rm` archives by default in `.archive/`. `pg undo` lists actions Paragma took on its own. Use the listed action number to reverse one.

### Ordered calls

Add `--order` to each dependent command in a batch. Steps start at 1 with no gaps. All members of a step run together. The next step starts only after every member succeeds. Results stay in input order. A failed step stops its chain. A search with no matches counts as a completed lookup. Unnumbered commands retain their usual batch behavior.

```sh
pg batch '[["write","plan/check","Verified","--order","1"],["read","plan/check","--order","2"]]'
```

For calls sent separately use a **fresh group name** per chain, in the same conversation, project and directory. For example, send `pg write plan/check Verified --order build42:1` and `pg read plan/check --order build42:2` together. For two parallel members of step 1, give **both** the value `build42:1/2`. The last number tells pg how many members must finish. MCP tools take the same value in `order`, including calls inside `pg_batch`. Use a different name for a retry. Standalone calls wait up to 10 seconds for missing stages, or 10 minutes for a running stage. Start the next stage within a minute. Only local coordination metadata is stored, for up to a day before the next cleanup.

## Data controls

**Local memory.** By default projects live in `~/.paragma/projects/` outside your source tree. Each contains Markdown and local state. The agent can share retrieved text with its own provider according to that client's settings. Local search needs no model account.

**Autonomy and import.** Review `pg setup autonomy` and `pg setup import`. Check the configured provider, allowed data and whether decisions are logged or applied. Import can send source text to the chosen model. Inspect proposed entries before accepting them. `pg setup --autonomy status` shows the current mode. `pg doctor` reports invalid settings in `~/.paragma/config.toml`.

**Recovery suggestions.** Recent results and repeated failures may suggest checking a flaky test or saving a fix. These hints do not create notes or handoffs. Use `pg write` to save a chosen fix and `pg finish` to record a handoff. `pg doctor --experts` shows local evidence and the actions agents actually reported.

**Local maintenance.** Run `pg doctor --maintenance` to review failed and recovered runs, repeated error signatures, unread notes, code drift, likely duplicates and conflicts. The scores prioritise review; they do not change retrieval. The first interval covers 30 days. After reviewing, add `--checkpoint` to start a new interval and track folder growth. Neither command edits notes. `pg skill maintenance` explains the checks.

Optional: in `pg setup` select **Local facts**, or run `pg setup --local-facts on` in a linked project. This permits `pg doctor --maintenance --facts-from FILE` (repeat for more files) to count Codex command exits and Claude Code tool results in selected JSONL exports, or checkboxes in Markdown memory exports, up to 16 MiB each. No automatic collection, model calls or transcript storage. It is off by default per project and computer. Check or revoke with `pg setup --local-facts status` or `pg setup --local-facts off`.

### Picking a Decision model

Run `pg setup --provider gemini --autonomy-key -` (or choose `openrouter`) with the key on stdin, not in the command line. This saves the key locally and makes a small test request with the word `ok`, not your project. It does not turn autonomy on. A key in the environment takes priority over the saved key. The settings screen also checks a key in the background on save and shows the verified model. If you edit the local configuration directly, discovery happens on the next permitted model request; reading status alone sends nothing.

- **Auto** ranks stable numeric versions in the selected family, newest first. For [Gemini Decisions](https://aistudio.google.com/docs/decisions-api) that is the Gemini Decision family; for [OpenRouter Decisions](https://openrouter.ai/docs/guides/features/decisions) it stays with TypeSafe Jev rather than changing vendors. New candidates are checked with neutral input before they receive project material. This verifies availability and a valid answer, not a universal quality ranking. A newer denied model can fall back to an older accessible one. Rate limits and outages do not trigger a fan-out of calls.
- **Inspect or refresh:** `pg setup --autonomy status` shows the last verified selection for this key and endpoint. Auto refreshes on use after 24 hours. `pg setup --model auto` explicitly refreshes a saved key. A numeric ID with the old generated default comment migrates to auto; a manual ID without that marker is kept.
- **Pin:** `pg setup --model MODEL_ID` skips discovery. Use it if your provider does not expose a compatible model list or if you prefer a specific version. A pinned ID never falls back to another model.
- **Check before acting:** `pg setup --autonomy dry --allow writes --orchestration on` logs decisions without applying them. Switch to `--autonomy on` only after checking what the configured provider may see.

### Reviewing and recovering autonomous work

With `--orchestration on`, a second pass checks up to 12 proposed actions together, asking both whether each is right and whether it is a mistake. Review stays on the chosen provider. Set `review_model` in `[autonomy]` to pin a separate model on that provider, or leave it empty for a separate pass by the selected worker model. An unrelated saved key never reroutes project material. The project token cap includes the provider's reported input usage for model verification, worker and reviewer. It stops subsequent calls once reached, not a call already underway.

Allow both `writes` and `code` before Paragma can compare project memory with commit history, diffs, or command diagnostics through Decision. Code-only permission keeps the scoped commit log local; local matching skills and other CLI hints do not require sending either source.

Ordinary choices wait for the end of the batch in the brief. Pending work, questions and recent results remain visible in `pg setup --autonomy status`. Uncertain actions still require a decision; uncertainty is not consent. After a temporary interruption the next eligible run can recheck a staged proposal for up to 24 hours. The local ledger holds a clipped, masked review excerpt. Changes in permissions, keys, the resolved worker or reviewer model, reviewer policy or affected notes invalidate stale work. Learned confidence thresholds are scoped to the worker model, kind of work and question. A new or unresolved model does not inherit a more permissive threshold. `pg setup --autonomy status` reports successful uncached replies by model and role, with the provider's reported input tokens and observed mean response time. These figures are local measurements, not a price or a quality ranking. Changed decision settings require a fresh run before applying work. Prior undo and safety limits still apply. A stopped operation that was already being applied is flagged for inspection, not blindly run again.

If writing the action journal fails, pg tries to reverse its own change. The status distinguishes an application, a successful rollback, a failure and an incomplete operation. A rollback isn't counted as user feedback. `pg undo` still lists completed actions for manual review. If a later edit makes a safe reversal impossible, inspect the note instead of assuming it was restored. For automatic archives or moves, pg checks the record ID and exact saved bytes under its project write lock. Older journal entries that lack the required identity or edit evidence may require manual reversal. The lock coordinates pg writers; another editor is not required to respect it.

**Credentials.** Use `pg write --secret "Build key" -` with a trusted local source on stdin. The dash reads to end of input. This stores the value in the project's env file. A child started by `pg run` receives the project's secrets in its environment, so run only commands you trust. Refer to this example by `$BUILD_KEY`. Paragma masks known values in captured output. Keep secrets out of chats, notes, logs and shell history.

Older provider keys in `[keys]` are imported once to the machine's `paragma.env`. Use the local setup key control or `pg setup --autonomy-key -` to replace a saved key. Use `pg setup --autonomy-key ""` to remove a saved key; an environment key must be removed from the shell separately. If a key update is interrupted, Decision pauses instead of using a partly saved configuration. Run `pg setup --autonomy off --allow none`, verify which key or environment override should be used, and explicitly allow only the sources you want before turning Decision on again. Other local memory work is unaffected. Project env files have a separate opt-in setting for sync. Keep local memory and its backups private.

Paragma coordinates its own configuration writes. If you use a separate
editor, reload `config.toml` before saving changes made alongside setup or
the terminal interface.

## Sync and backups

`pg sync` shows the destination and last sync status. Use the **Sync** view in `pg` to browse folders, review the files and size, and check the cloud client. You can also connect from the CLI. Pick one destination.

```sh
pg sync connect
pg sync connect git https://gitlab.com/me/notes.git
pg sync connect onedrive
pg sync connect folder "D:\Sync\Paragma"
pg sync connect webdav https://cloud.example.com/remote.php/dav/files/me/Paragma --user me
```

The first command connects to GitHub. Use `--new` for a new private memory repository. Cloud shortcuts include `onedrive`, `gdrive`, `dropbox` and `icloud`. Background sync transfers changes in both directions. Use `pg sync now`, `pg sync pause`, `pg sync resume` or `pg sync disconnect` to control it. `pg sync history` lists earlier activity.

| Situation | What to check |
| --- | --- |
| Keep work local | `pg sync projects --skip <names>` excludes projects. `pg sync files on --limit <MB>` controls attachments. Project env files require `pg sync env on` and are excluded from public repositories. Local `.pg/` indexes stay on the machine. |
| Two machines edit the same lines | Folder and WebDAV sync preserve conflicting text in `name.conflict.md`. Resolve it in the Sync view. Git sync keeps both sets of lines in the note. |
| A cloud file has only partly arrived | Sync waits for the next pass. A suddenly empty folder does not trigger mass deletion. |
| Change destination | `pg sync move onedrive` or `pg sync move git <address>` copies memory, tests the connection and verifies file contents before leaving a pointer for the other computers. |
| Memory already exists there | Check which copy is current. `--there join` combines them, `--there update` refreshes an older copy, `--there replace` overwrites the destination and `--there take` adopts the remote copy locally. Review the backup first. |

To make a backup, run `pg sync backup`. Find local copies with `pg sync backups`. A ZIP contains a file list and hashes. `pg sync restore <zip> --check` previews the restore. Restoring merges by default, and `--replace` replaces the current memory. `pg sync backup --daily on --to <folder>` runs on the first command of each day and keeps the last seven daily copies.

## Internals

1. **Index the project.** Markdown holds the plan, handoffs, decisions and notes. A write updates the note atomically. Repeated structured records can update an existing entry. Local indexes can be rebuilt from the files. `pg doctor` checks their integrity.
2. **Retrieve by text and meaning.** Paragma merges ranked results from SQLite FTS5 and an embedded [potion-multilingual-128M](https://huggingface.co/minishlab/potion-multilingual-128M) model reduced to Latin scripts and quantized to four bits.
3. **Connect notes to code.** Parsers map symbols and calls across languages. They also cover shaders, SQL, GraphQL, Protobuf, Dockerfiles, CI and Compose files, Vue, Svelte, embedded queries and Markdown sections. A note can point to a path and symbol and retain the code state it described. Renames and edits can prompt a review.
4. **Check the impact.** `pg ls --changed` compares the checkout with the latest commit. It distinguishes known callers from name matches and includes affected tests. Changes to schema fields and references outside function bodies can surface too. For dependency questions, `pg find "serde_json Value get"` can consult locally available source at the project's locked version.
5. **Choose hints.** The kernel uses recorded facts about commands, edits and earlier suggestions. It weighs hints by past responses and fits them into the available context. Heavier checks can run in the background after `pg finish`.

## Building from source

From a checkout with Rust, Bash and curl installed, fetch the source model once (about 500 MB). The build embeds the processed model in `pg`.

```sh
bash tools/build-model/fetch.sh
cargo build --release --locked
cargo test --release --locked
```

The executable is in `target/release/`. See [package builds](INSTALL.md#build-packages-locally) for the optional client bundles.

## Credits

Paragma uses the [MIT license](LICENSE). Minish Lab's potion-multilingual-128M model and the tree-sitter grammars use MIT licenses. SQLite is in the public domain.

[Return to the README](README.md)
