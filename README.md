<p align="center">
  <img src=".github/assets/banner.png" width="100%" alt="Paragma, written in large purple pixel letters">
</p>

<h3 align="center">Stop explaining your project to your agent twice.</h3>

```sh
npm install -g paragma
```

<p align="center">
  Paragma gives Claude Code, Codex and other coding agents a project memory that lasts between conversations.<br>
  Install it yourself, or ask your agent to follow <a href="INSTALL.md">INSTALL.md</a>.
</p>

<p align="center">
  <a href="https://www.npmjs.com/package/paragma"><img src="https://img.shields.io/npm/v/paragma?style=flat-square&label=npm&color=7c5cd6&labelColor=14111f" alt="npm version"></a>
  <a href="LICENSE"><img src="https://img.shields.io/github/license/Utku4836/Paragma?style=flat-square&color=7c5cd6&labelColor=14111f" alt="License"></a>
</p>

Every new conversation starts from zero. You repeat the rules, explain old choices and hit the same bug again.

Paragma saves your project's decisions, rules and solved errors on your computer. The next conversation continues from there, even with another agent.

## Decided on Monday, known on Thursday

On Monday, Claude Code saves a decision:

```sh
pg write --decision "Count refunds from delivery" --why "The return period starts on receipt"
```

<img src=".github/assets/continuity.svg" width="100%" alt="On Monday, Claude Code saves the decision to count refunds from delivery in the project memory. On Thursday, Codex runs pg open and gets the decision with its reason.">

On Thursday, Codex opens the project and gets a short brief with the decision and its reason.

## Get started

1. Run `npm install -g paragma` on Windows, macOS or Linux.
2. Run `pg setup` and choose your agent.
3. Run `pg open my-project` in your project folder.

Then start a new conversation. Your agent has instructions to open the project itself. The [field guide](GUIDE.md) covers the rest.

## What it keeps

- **Decisions** with their reasons, and **rules** to follow.
- **Errors and fixes.** Run tests with [`pg run`](GUIDE.md#inspect-a-change), and a known error comes back with its fix.
- **[Open steps and handoffs](GUIDE.md#start-and-hand-off-work)** for the next conversation.
- **[Project skills](GUIDE.md#project-skills)**: steps for repeated work, like publishing a release.
- **[Notes](GUIDE.md#notes-and-files-across-projects)** in Markdown, with links and attached files.

Search all of it with `pg find`:

<img src=".github/assets/recall.svg" width="100%" alt="pg find with the words refund window. Among many notes, the first results are a decision, an error with its fix, and a rule.">

The last result shares no word with the search. It matched by meaning.

Run [`pg`](GUIDE.md#terminal) to browse and edit everything yourself:

<img src=".github/assets/pg-notes.png" width="100%" alt="The Notes screen of pg in a terminal: note folders on the left, a linked note with a checklist on the right.">

## Supported agents

[`pg setup`](GUIDE.md#connect-your-agent) can add:

| | Instructions | [Hooks](GUIDE.md#hooks) | [MCP](GUIDE.md#mcp) |
| --- | :---: | :---: | :---: |
| Claude Code | ✓ | ✓ | ✓ |
| Codex | ✓ | ✓ | ✓ |
| Antigravity | ✓ | – | ✓ |
| OpenCode | ✓ | – | – |
| Claude Desktop, Cursor | – | – | ✓ |

Instructions tell the agent how to use `pg`. Hooks load the brief when a conversation starts. MCP offers `pg` as tools.

## Your data

Your notes are Markdown files in `~/.paragma/projects/`, outside your repository. Saving and searching run locally and need no model calls. Your agent still sends what it reads to its own provider.

[Sync](GUIDE.md#sync-and-backups) is optional: a Git repository, a cloud folder or WebDAV.

## Questions

### How is this different from CLAUDE.md?

Paragma adds a short section to CLAUDE.md and keeps its memory separately. That memory grows as you work, serves every connected agent and is searched, not loaded whole.

### Does it need the internet?

To install, yes. After that, saving and searching work offline. A daily update check and optional sync use the network.

### How do I remove it?

Run `pg setup all --no-mcp` and `pg setup all --global --no-hooks` (`--dir .` for one folder). Delete the Paragma section from your agent's instructions, then run `npm uninstall -g paragma`. Your notes stay in `~/.paragma` until you delete that folder.
