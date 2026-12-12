# Setting up Paragma for a user

Run the commands on the machine where the user runs their agent. Start in the
project folder if they want a project-specific setup.

## Find or install pg

Check `pg --version` first. If pg is missing, use Node.js 18 or later and run
`npm install -g paragma`. Without Node.js, use the [standalone build](https://github.com/Utku4836/Paragma/releases)
for this machine and put `pg` on the user's PATH.

Run `pg setup guide` to see available apps, global setup status and examples.
Without a terminal, `pg setup` prints the same guide. In a terminal, `pg setup`
opens the interactive setup screen. If the installed version doesn't recognize
`guide`, use `pg setup --list` and `pg setup --help` in place of the topic guides.

If you're already connected over MCP, use the `pg` tool with
`{"args":["setup","guide"]}`. Replace `guide` with a topic for details.

## Choose the scope

Ask which app the user wants to connect and whether the instructions should
apply in this folder or in every conversation. Use the app ID from the guide.
For example, choose **one** of these for Codex.

- `pg setup codex --dir .` adds the instructions to this folder's AGENTS.md.
- `pg setup codex --global` adds them to the user's global Codex instructions.

Paragma maintains its own section. Keep the user's other instructions intact.

## Offer the optional features

Basic setup works locally without a key. Each topic below prints help.
Run only the commands for the features the user wants.

| Topic | What to ask |
| --- | --- |
| `pg setup hooks` | Should Claude Code or Codex run pg automatically? In which scope? |
| `pg setup mcp` | Which apps should have pg tools in every conversation? |
| `pg setup autonomy` | Which provider may receive which data? Should it log or apply decisions? |
| `pg setup sync` | Should memory stay local or go to a private destination? |
| `pg setup import` | Which existing instructions or notes may the model process? |

The user enters keys locally. Keep them out of chat and command arguments.
Before importing, link the intended project and confirm the user wants its
text sent to the model. Show the proposed entries before using `--yes`.

## Verify

Check the path printed by setup. For folder instructions, verify the Memory
(Paragma) section in that file. For global instructions or MCP, check
`pg setup --list`. For a linked project, run `pg doctor`. To link a new
folder, use `pg open` with the user's project name, for example `pg open shop`.

Report what changed and any remaining steps, such as reviewing hooks in
Codex with `/hooks`. Start a new conversation to load the instructions.
For MCP, restart the app and verify that `pg_open` is available.
