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

Claude Code and Codex can load a project brief at session start. After an edit, hooks can surface rules for the changed code and callers that may need updates. When a test fails, they can bring back a recorded fix. Hooks leave the edit decision to the agent.

Choose a folder or global scope in `pg setup`. Use `pg setup hooks` to see the commands for both scopes. In Codex, review the hooks with `/hooks`. Hooks and the MCP server work independently.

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

**Ctrl+K** opens the command and note picker. **/** searches memory. In the editor use **Ctrl+D** for today's date, **Ctrl+T** for a table, **Tab** to move between cells, **Ctrl+Enter** for a to-do and `[[` for note links. The editor supports tabs, clipboard operations, selection, undo and find.

Set `theme` in `~/.paragma/config.toml` for a light or dark terminal. Use `icons = "nerd"` if your font supports Nerd Font glyphs and the terminal shows fallback shapes.

### Notes and files across projects

Each project has its own notes, plan, attachments and skills. Switch projects in **Projects** or use `pg --project <name> find "<topic>"`. To look across projects, use `pg find "<topic>" --all`.

In **Notes** (**3**), press **n** to write a new note or **N** to create a folder. **Enter** edits a note and **→** reads it. **Ctrl+P** switches between writing and reading. Use **Ctrl+G** to browse without losing the current draft, **Ctrl+PgUp/PgDn** to change tabs, and **Ctrl+S** to save. The library stays beside the editor on wide terminals; **Ctrl+B** hides or shows it. On smaller screens, opening a note uses the whole width.

Press **l** on a note to follow outgoing links or backlinks. Markdown remains on disk: Obsidian-style `[[path#heading|label]]` displays the label and opens the linked note. The picker recognizes YAML `aliases` too. Attach PDFs, images and Office files to keep the originals alongside the note. Paragma can read a Word section, an Excel range or a PowerPoint slide individually. [File and task commands](#write-and-maintain-memory)

### Local preferences and code fragments

To provide a short cue in every project, put non-sensitive text in
`preferences.md` directly under your Paragma home. The brief uses up to 240
characters from this regular, non-symlink file (16 KiB limit). It does not
load other projects' preferences. As with every brief, an agent reading it
may share it with its model provider. Use `pg personal cue --clear` to stop
including the cue without removing saved preferences.

### Personal Brain

Use `pg personal` locally for owner preferences that should be available from
any project. Look up only the owner preference relevant to the task, and save or change an entry only at the owner’s request. It uses the existing `preferences.md` as its source and preserves
the old short shared cue. New entries are not added to project search,
briefs, sync or backups, or exposed through project MCP. Save your own
private backup of `preferences.md` if you need it elsewhere. This is an
application data boundary, not an operating-system restriction on a client
you have authorized to read local files or run commands. Project file reads,
and imports do not read the owner store. Checkout-based code and document
search exclude the active Paragma data tree, even when a custom data home
sits inside a checkout. Only checkout-source changes are eligible for
optional model review. Use the memory commands to read project notes in
their own scope.

Versions before 0.9.1 do not understand structured `preferences.md`: they
may show its format marker rather than your cue, or skip it. Keep all
clients sharing one data home on 0.9.1 or newer. If you must use an older
client, give it a separate data home and copy only a non-sensitive plain
text cue (read it with `pg personal cue` on the newer client). Do not point
an older binary at the structured store or overwrite the private original.

```sh
pg personal category add Writing
pg personal tag add docs
pg personal add "Use concrete examples" --origin stated --source "Documentation feedback"   --category Writing --tag docs --reason "Readers need to see the format"
pg personal find examples --category Writing
pg personal show p1
```

Use `edit` to correct an entry without changing its ID, `move` for its
category, `retag` for its tags, and `remove` to delete it from current memory.
`category` and `tag` can list, add, rename, merge or remove labels. Move or
merge the entries before removing a nonempty category. Removing a tag removes
that label, not its entries. Use `--origin inferred` to keep an inference
distinct from something the user said. An explicit local lookup may be
sent to a model by the client that asked for it. Keep credentials out of
these notes.

`pg find --contains refund_` adds up to three literal matches in qualified
symbol names in one project. It does not change the default query policy.

### Project skills

When a test fails again, Paragma looks for a matching fix. If the same problem keeps coming back, it can suggest saving a skill. An agent can also write a skill for a routine task such as publishing a release.

Each project has a `<project>-skills/` folder. Keep one procedure per file, grouped by topic. Record when to use it, the steps, the pitfalls and how to verify the result. Link to the original error or test so the next agent can check the reasoning.

The project brief lists skills. `pg find` searches them with other notes, and `pg skill <name>` opens the full procedure.

Failed tests and builds can suggest a matching project skill through either
the normal hook or `pg run`. Open the named skill with `pg read`, check that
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

**Automatic records.** Paragma can reconstruct a missing handoff from logged actions, draft a fix when a test starts passing, or flag a test that both passed and failed on unchanged code. A repeated fix can become a draft rule for review. Inspect `pg undo` and `pg doctor --experts`. The latter shows what each expert reported and how often agents acted on its suggestions.

**Local maintenance.** Run `pg doctor --maintenance` to review failed and recovered runs, repeated error signatures, unread notes, code drift, likely duplicates and conflicts. The scores prioritise review; they do not change retrieval. The first interval covers 30 days. After reviewing, add `--checkpoint` to start a new interval and track folder growth. Neither command edits notes. `pg skill maintenance` explains the checks.

Optional: in `pg setup` select **Local facts**, or run `pg setup --local-facts on` in a linked project. This permits `pg doctor --maintenance --facts-from FILE` (repeat for more files) to count Codex command exits and Claude Code tool results in selected JSONL exports, or checkboxes in Markdown memory exports, up to 16 MiB each. No automatic collection, model calls or transcript storage. It is off by default per project and computer. Check or revoke with `pg setup --local-facts status` or `pg setup --local-facts off`.

### Picking a Decision model

Run `pg setup --provider gemini --autonomy-key -` (or choose `openrouter`) with the key on stdin, not in the command line. This saves the key locally and makes a small test request with the word `ok`, not your project. It does not turn autonomy on. A key in the environment takes priority over the saved key. The settings screen also checks a key in the background on save and shows the verified model. If you edit the local configuration directly, discovery happens on the next permitted model request; reading status alone sends nothing.

- **Auto** ranks stable numeric versions in the selected family, newest first. For [Gemini Decisions](https://aistudio.google.com/docs/decisions-api) that is the Gemini Decision family; for [OpenRouter Decisions](https://openrouter.ai/docs/guides/features/decisions) it stays with TypeSafe Jev rather than changing vendors. Availability and a valid answer are verified, not a universal quality ranking. A newer denied model can fall back to an older accessible one. Rate limits and outages do not trigger a fan-out of calls.
- **Inspect or refresh:** `pg setup --autonomy status` shows the last verified selection for this key and endpoint. Auto refreshes on use after 24 hours. `pg setup --model auto` explicitly refreshes a saved key. A numeric ID with the old generated default comment migrates to auto; a manual ID without that marker is kept.
- **Pin:** `pg setup --model MODEL_ID` skips discovery. Use it if your provider does not expose a compatible model list or if you prefer a specific version. A pinned ID never falls back to another model.
- **Check before acting:** `pg setup --autonomy dry --allow writes --orchestration on` logs decisions without applying them. Switch to `--autonomy on` only after checking what the configured provider may see.

### Reviewing and recovering autonomous work

With `--orchestration on`, a second pass checks up to 12 proposed actions together, asking both whether each is right and whether it is a mistake. By default it uses the other configured provider if both keys are available, otherwise the worker again. Set `review_model` in `[autonomy]` to pin a separate reviewer on the worker's **same provider**. The project token cap includes the provider's reported input usage for worker, reviewer and context hooks. It stops subsequent calls once reached, not a call already underway.

Ordinary choices wait for the end of the batch in the brief. Pending work, questions and recent results remain visible in `pg setup --autonomy status`. Uncertain actions still require a decision; uncertainty is not consent. After a temporary interruption the next eligible run can recheck a staged proposal for up to 24 hours. The local ledger holds a clipped, masked review excerpt. Changes in permissions, keys, the resolved worker or reviewer model, reviewer policy or affected notes invalidate stale work. Learned confidence thresholds are scoped to the worker model, kind of work and question. A new or unresolved model does not inherit a more permissive threshold. Prior undo and safety limits still apply. A stopped operation that was already being applied is flagged for inspection, not blindly run again.

If writing the action journal fails, pg tries to reverse its own change. The status distinguishes an application, a successful rollback, a failure and an incomplete operation. A rollback isn't counted as user feedback. `pg undo` still lists completed actions for manual review. If a later edit makes a safe reversal impossible, inspect the note instead of assuming it was restored. For automatic archives or moves, pg checks the record ID and exact saved bytes under its project write lock. Older journal entries that lack the required identity or edit evidence may require manual reversal. The lock coordinates pg writers; another editor is not required to respect it.

**Credentials.** Use `pg write --secret "Build key" -` with a trusted local source on stdin. The dash reads to end of input. This stores the value in the project's env file. A child started by `pg run` receives the project's secrets in its environment, so run only commands you trust. Refer to this example by `$BUILD_KEY`. Paragma masks known values in captured output. Keep secrets out of chats, notes, logs and shell history.

Provider keys entered in the `[keys]` section of the configuration move to the machine's `paragma.env` on the next command. Project env files have a separate opt-in setting for sync. Keep local memory and its backups private.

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
