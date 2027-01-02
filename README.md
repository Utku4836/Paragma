<p align="center">
  <img src=".github/assets/banner.png" width="100%" alt="Paragma, written in large purple pixel letters">
</p>

<h3 align="center">Stop explaining your project to your agent twice.</h3>

<p align="center">
  Paragma is a memory for Claude Code, Codex and other coding agents. It knows your project, and it knows you.<br>
  Paste this to your agent, and it does the rest:
</p>

```text
Set up Paragma's memory for me: read https://raw.githubusercontent.com/Utku4836/Paragma/main/INSTALL.md
and follow it. Ask me only what is mine to decide. At the end, keep one thing about me and show me how a
new conversation gets it.
```

<details>
<summary>Türkçe</summary>

```text
Bana Paragma hafızasını kur: https://raw.githubusercontent.com/Utku4836/Paragma/main/INSTALL.md dosyasını
oku ve uygula. Yalnızca benim karar vermem gerekenleri sor. Sonunda hakkımda bir şey kaydet ve yeni bir
konuşmaya nasıl geldiğini göster.
```

</details>

<p align="center">
  <a href="https://www.npmjs.com/package/paragma"><img src="https://img.shields.io/npm/v/paragma?style=flat-square&label=npm&color=7c5cd6&labelColor=14111f" alt="npm version"></a>
  <a href="LICENSE"><img src="https://img.shields.io/github/license/Utku4836/Paragma?style=flat-square&color=7c5cd6&labelColor=14111f" alt="License"></a>
</p>

Every new conversation starts from zero. You repeat the rules, explain old choices and hit the same bug again.

Paragma keeps your project's decisions, rules and solved errors, and how you like to work, on your computer. The next conversation continues from there, even with another agent.

<img src=".github/assets/continuity.svg" width="100%" alt="One conversation saves something in the project memory. The next conversation, with another agent, already has it.">

## The first five minutes

You set it up once. After that you talk to your agent as always, and run `pg` when you want to look.

| Say | What happens |
| --- | --- |
| "Keep in mind that I like short answers" | It is kept about you, and every project knows it |
| "We use Postgres, because several services write" | The decision is kept with its reason |
| "Next time: the refund report" | It becomes a step the next conversation takes up |
| "What do you know about me?" in a new conversation | You hear it back |

A note comes best when it also holds how you would ask for it. Your agent writes that with each one, in your language.

## Set it up yourself

1. Install it: `npm install -g paragma`. Without Node.js:

   ```sh
   curl -fsSL https://raw.githubusercontent.com/Utku4836/Paragma/main/install.sh | sh    # Linux, macOS
   irm https://raw.githubusercontent.com/Utku4836/Paragma/main/install.ps1 | iex         # Windows PowerShell
   ```

2. Run `pg setup` and choose your agents. `pg setup --check` tries what was set up.
3. Run `pg open my-project` in your project folder.

Then start a new conversation. What the moment calls for comes by itself:

| When | Your agent gets |
| --- | --- |
| A conversation starts | Where the project stands, and what you want from every agent |
| You send a message | The notes close to it, in any language |
| A file is about to change | The rules and decisions about it |
| A command fails | The fix that worked last time |

## What it keeps

- **Decisions** with their reasons, and **rules** to follow.
- **Errors and fixes.** Run tests with [`pg run`](GUIDE.md#inspect-a-change), and a known error comes back with its fix.
- **[You](GUIDE.md#personal-memory)**: say once how you like things, and every project knows. You can read, correct and forget all of it.
- **[Open steps and handoffs](GUIDE.md#start-and-hand-off-work)** for the next conversation.
- **[Project skills](GUIDE.md#project-skills)**: steps for repeated work, like publishing a release.
- **[Keys](GUIDE.md#keys)** your agent can use and never sees.
- **[Notes](GUIDE.md#notes-and-files-across-projects)** in Markdown, with links and attached files.

It also points out [what is out of date](GUIDE.md#what-is-out-of-date), such as a goal for a version you have already released.

Search all of it with `pg find`:

<img src=".github/assets/recall.svg" width="100%" alt="A search with the words refund window brings up a decision, an error and a rule.">

The last result shares no word with the search. It matched by meaning.

Run [`pg`](GUIDE.md#terminal) to browse and edit everything yourself:

<img src=".github/assets/pg-notes.png" width="100%" alt="The Notes screen of pg in a terminal: note folders on the left, a linked note with a checklist on the right.">

## Supported agents

[`pg setup`](GUIDE.md#connect-your-agent) can add:

| | Instructions | [Hooks](GUIDE.md#hooks) | [MCP](GUIDE.md#mcp) |
| --- | :---: | :---: | :---: |
| Claude Code | ✓ | ✓ | ✓ |
| Codex | ✓ | ✓ | ✓ |
| Antigravity | ✓ | ✓ | ✓ |
| OpenCode | ✓ | ✓ | – |
| Claude Desktop, Cursor | – | – | ✓ |

Instructions tell the agent how to use `pg`. Hooks bring what the moment calls for, by themselves. MCP offers `pg` as tools.

## Your data

Your notes are Markdown files in `~/.paragma`, outside your repository. Saving and searching run locally and need no model calls. Your agent still sends what it reads to its own provider.

[Sync](GUIDE.md#sync-and-backups) is optional: a Git repository, a cloud folder or WebDAV.

## Questions

### How is this different from CLAUDE.md?

Paragma adds a short section to CLAUDE.md and keeps its memory separately. That memory grows as you work, serves every connected agent and is searched, not loaded whole.

### Does it need the internet?

To install, yes. After that, saving and searching work offline. A daily update check and optional sync use the network.

### How do I remove it?

Run `pg setup --remove`. It takes out what Paragma added to your agents, leaves your own lines, and says how to remove the program. Your notes stay in `~/.paragma` until you delete that folder.

### Another program is called pg here

PostgreSQL tools and some systems have a `pg` of their own. `paragma` runs the same commands.
