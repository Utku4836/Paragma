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

## Install a bundled server

Choose **one** MCP installation per client. If `pg setup --list` already shows
a server for that app, keep it or remove that registration with
`pg setup <app> --no-mcp` before switching. Hooks and normal CLI instructions
still work independently. The packages include their own pg executable.
Use the archive for your OS and CPU. For a release download, check its
SHA-256 against the release manifest.

GitHub releases include the Claude Desktop bundle. For Claude Code and
Codex, use `pg setup` for the standard connection. To use a plugin ZIP with
one of those clients instead, build it locally as shown below. Older release
archives are unchanged.

| Client | Installation |
| --- | --- |
| Claude Desktop | Open `paragma-desktop-<target>.mcpb`, review the local server and confirm installation in Claude Desktop. |
| Claude Code | Extract `paragma-claude-code-<target>.zip` into its own folder. Run `claude plugin validate <folder>` followed by `claude --plugin-dir <folder>` for a session. |
| Codex | Extract `paragma-codex-<target>.zip` into a folder, including the hidden `.agents` directory. Run `codex plugin marketplace add <folder>` and `codex plugin add paragma@paragma-local`. |

The coding plugins include the coding, projects and knowledge skills. The
server uses the same local memory as the CLI. When the client starts pg
in the plugin directory, specify the intended project with the tool's
`project` field. For an unambiguous default and project prompts, set
`PARAGMA_PROJECT` in the server environment before starting the client.
Run project builds from the actual source checkout. The bundle directory
is never automatically linked as a code folder.

To remove the local Codex plugin, run `codex plugin remove paragma@paragma-local`.
For Claude Code, start a session without `--plugin-dir`. Remove the Desktop
extension in Claude Desktop. Removing a bundle leaves project memory intact.

### Build packages locally

The release workflow uses Python 3.12 to build the Claude Desktop bundle
from the same pg binary as the CLI. Without `--desktop-only`, the packaging
script also builds the Claude Code and Codex ZIPs. For example, on Windows
x64, after building pg:

```sh
python tools/package-plugins.py target/release/pg.exe windows-x64
```

Find the archives in `target/plugins/`. The supported target names match
the GitHub build matrix (windows, linux or darwin with x64 or arm64).
Use a native binary for the selected target. On Unix, preserve executable
permissions when extracting the archive.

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
`pg setup --list`. A global hook entry is configuration, not confirmation
that the client accepted or ran it. For a folder-scoped hook, verify it in
the client while working in that folder. For a linked project, run
`pg doctor`. To link a new
folder, use `pg open` with the user's project name, for example `pg open shop`.

Report what changed and any remaining steps, such as reviewing hooks in
Codex with `/hooks`. Start a new conversation in the linked folder and
check that the expected project brief appears. No hook saves a handoff on
its own.
For MCP, restart the app and verify that `pg_open` is available.
