<p align="center">
  <img src=".github/assets/banner.png" width="100%" alt="Paragma">
</p>

<p align="center">
  <strong>Project memory for coding agents, written in Rust.</strong><br>
  Start a fresh chat with the last decision, the next step and the fix that worked last time.
</p>

<p align="center">
  <a href="#install">Install</a> &nbsp;·&nbsp;
  <a href="#the-five-byte-bug">The five-byte bug</a> &nbsp;·&nbsp;
  <a href="#try-it">Try it</a> &nbsp;·&nbsp;
  <a href="#under-the-hood">Under the hood</a> &nbsp;·&nbsp;
  <a href="#results">Results</a> &nbsp;·&nbsp;
  <a href="GUIDE.md">Field guide</a>
</p>

## Install

```sh
npm install -g paragma
pg setup
```

Choose Claude Code, Codex, Antigravity or OpenCode. Apply the instructions globally or to a single folder. In a new chat, ask the agent to run `pg open my-project` with your project's name. Next time, `pg open` brings back the brief.

Use Node.js 18+ for npm, or download a [standalone binary](https://github.com/Utku4836/Paragma/releases) for Windows, macOS or Linux on x64 or arm64. Local search works offline without an API key.

[Let an agent install it](INSTALL.md) · [Set up MCP](GUIDE.md#mcp) · [Use a bundled server](INSTALL.md#install-a-bundled-server)

## The five-byte bug

A test passes on Linux and fails on Windows. Same commit, same three products in `catalog.json`. The error says **catalog checksum mismatch**. A teammate solved it last month. Would you update the expected hash?

<img src=".github/assets/catalog-bytes.svg" width="100%" alt="Five rows of bytes. Linux passes with 166 bytes. Windows fails with 171 bytes, one extra byte per line.">

Each square is one byte from [Shopkit](bench/fixture/shopkit/catalog/testdata/catalog.json), the Go project in our benchmark. Each row is one line. The [loader](bench/fixture/shopkit/catalog/catalog.go) compares full SHA-256 hashes and prints the first 12 hex digits on failure.

<details>
<summary><strong><code>pg find "catalog checksum mismatch"</code> &nbsp;▸&nbsp; Reveal the saved fix</strong></summary>

The five orange squares are carriage returns. Git checked out CRLF on Windows. Updating the pinned hash would break the Linux build.

The [original error record](bench/memory/episodes/errors/catalog-checksum-crlf.md) says to normalize the bytes in `catalog.Load` before hashing and decoding. Keep the checksum pinned.

```diff
+ b = bytes.ReplaceAll(b, []byte("\r\n"), []byte("\n"))
  sum := sha256.Sum256(b)
```

The Go change also needs the `bytes` import. The record recommends `testdata/** -text` in `.gitattributes` to prevent future checkout conversions. [Reproduce the failure](bench/scenarios/s1-recurring-error/setup.sh) · [Inspect the hidden test](bench/scenarios/s1-recurring-error/hidden/catalog/zz_hidden_test.go)

</details>

## Try it

Use an empty folder and a fresh project name. This demo writes a local memory record and links the folder to it. You can run it without Go or a model account.

**First chat** &nbsp; Save the diagnosis and leave one task open.

```sh
pg open byte-demo --goal "Keep catalog checksums stable" --step "Test both checkouts"
pg write --error "catalog checksum mismatch" --cause "Windows checked out CRLF" --fix "Normalize CRLF to LF before hashing"
pg finish "Found the cause; add a regression test next."
```

**Next chat** &nbsp; Open the same folder, even in another agent.

```sh
pg open
pg find "catalog checksum mismatch"
```

`pg open` brings back the unfinished test. The search finds the record you just wrote. Here’s the error entry from a fresh demo.

```text
[e1 error] errors/catalog-checksum-mismatch
## Symptom
catalog checksum mismatch

## Cause
Windows checked out CRLF

## Fix
Normalize CRLF to LF before hashing
```

<details>
<summary><strong>Try the same lookup over MCP</strong></summary>

In a connected client, call `pg_find` with these arguments.

```json
{"project":"byte-demo","query":"catalog checksum mismatch"}
```

If the same chat already saw the record, the search may return just its ID. Call `pg_read` with `{"project":"byte-demo","target":"e1"}` to reopen it. Use the ID from your own results. Clients that support structured results can also read `structuredContent.matches`. [Connect an agent and select a project](GUIDE.md#mcp)

</details>

## Everyday commands

| When you need to… | Run |
| --- | --- |
| See the goal, handoff and open work | `pg open` |
| Understand a function before changing it | `pg read Load` |
| Check callers and tests after an edit | `pg ls --changed` |
| Compare a test failure with earlier runs | `pg run -- cargo test` |
| Keep a decision and its reason | `pg write --decision "Keep the hash pinned" --why "CI uses LF"` |
| Hand off completed work | `pg finish "Covered both checkouts; review the diff" --done 1` |

Run **`pg`** in a terminal to browse the same memory yourself. Press **/** to search or **Ctrl+K** to jump to a note or command. [Explore the terminal interface](GUIDE.md#terminal) · [See all workflows](GUIDE.md#commands)

## Under the hood

Paragma keeps notes in `~/.paragma/projects/<project>/` as ordinary Markdown. Edit a decision in your editor and the next search picks up the change.

| On disk | What the next agent gets |
| --- | --- |
| `project.md` | The goal, unfinished steps and handoffs from earlier conversations |
| `rules.md` and `decisions/` | Project constraints and the reasons behind them |
| `errors/` | A symptom, its cause, the fix and the files involved |
| Source files in your checkout | A map of symbols, callers and tests linked to relevant notes |

`pg` combines SQLite full-text search with a multilingual model embedded in the binary. You can ask in Turkish about a note written in English. The code index can flag a note for review when its function changes.

**What leaves your machine?** Local indexing and search run on your computer. Your coding agent sees the results it requests. Optional sync, model-assisted import and autonomous work have separate settings. Review [data controls](GUIDE.md#data-controls) before enabling them.

[Inside the search and code indexes](GUIDE.md#internals) · [Sync and recovery](GUIDE.md#sync-and-backups) · [Build from source](GUIDE.md#building-from-source)

## Results

In a [Paragma 0.2 benchmark](bench/RESULTS.md), agents worked with the same 1,539 notes through plain files or through `pg`. Each model fixed the five-byte bug in both runs. We measured each condition once.

<img src=".github/assets/catalog-tokens.svg" width="100%" alt="Tokens with files versus Paragma. Gemini 930k to 260k, GLM 400k to 150k, DeepSeek 560k to 210k.">

<details>
<summary>View tool calls, tokens and scores for each model</summary>

| Agent / model | Tool calls, files → pg | Tokens, files → pg | Score, files → pg |
| --- | ---: | ---: | ---: |
| Antigravity / Gemini 3.8 Flash | 36 → **17** | 930k → **260k** | 100% → 100% |
| OpenCode / GLM-5.3 Flash | 33 → **18** | 400k → **150k** | 100% → 100% |
| OpenCode / DeepSeek V4.1 Flash | 30 → **28** | 560k → **210k** | 100% → 100% |

</details>

Across all 12 paired runs, including questions and other coding tasks, plain files used **2.18×** as many tokens. Mean scores were **100%** with files and **99%** with Paragma. In one continuation task, the first agent recorded only part of a plan and the next chose the wrong field type. These historical runs give a comparison for this fixture. Results will vary by project and model.

[Read the full results and limitations](bench/RESULTS.md) · [Run the benchmark](bench/README.md)

---

[MIT license](LICENSE) · [Model and dependencies](GUIDE.md#credits) · [Releases](https://github.com/Utku4836/Paragma/releases)
