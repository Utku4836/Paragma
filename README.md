<p align="center">
  <img src=".github/assets/banner.png" width="100%" alt="Paragma">
</p>

<p align="center">
  <strong>A local second brain for you and your coding agents.</strong><br>
  Share notes, decisions and fixes across sessions. Keep each project’s memory separate.
</p>

<p align="center">
  <a href="INSTALL.md">Installation</a> &nbsp;·&nbsp;
  <a href="GUIDE.md">Field guide</a> &nbsp;·&nbsp;
  <a href="https://github.com/Utku4836/Paragma/releases">Releases</a>
</p>

<p align="center">
  <strong><a href="GUIDE.md#commands">Command line (CLI)</a></strong><br>
  Install with <code>npm install -g paragma</code> and connect your agent with <code>pg setup</code>.<br>
  In your project folder, run <code>pg open my-project</code> once. Use <code>pg open</code> to resume.<br>
  Save a note with <code>pg write notes/idea "text"</code> and find it with <code>pg find "idea"</code>.<br>
  <code>pg steps</code> lists open tasks &nbsp;·&nbsp; <code>pg --help</code> lists commands
</p>

<a href="GUIDE.md#connect-your-agent">
  <img src=".github/assets/memory.svg" width="100%" alt="Shared project memory across agents. A paper plane carries a note between rooftops.">
</a>

<p align="center">
  <strong>Claude Code &nbsp;·&nbsp; Codex &nbsp;·&nbsp; Antigravity &nbsp;·&nbsp; OpenCode</strong><br>
  Switch agents without losing project rules, open tasks or handoffs.<br>
  <a href="GUIDE.md#hooks">Hooks</a> bring the project brief into Claude Code and Codex at startup.<br>
  The built-in <a href="GUIDE.md#mcp">MCP server</a> lets connected apps search, read and update project memory.
</p>

<img src=".github/assets/pg-notes.png" width="100%" alt="The pg Notes screen with project folders, a linked note, a checklist and the project skills folder.">

<p align="center">
  <strong>Your notebook in the terminal</strong><br>
  Open <a href="GUIDE.md#terminal"><code>pg</code></a> to switch projects, link Markdown notes and track tasks.<br>
  Attach PDFs, images, spreadsheets and slides. <a href="GUIDE.md#notes-and-files-across-projects">Search across projects</a>.
</p>

<a href="GUIDE.md#internals">
  <img src=".github/assets/index.svg" width="100%" alt="Hybrid search, code map and test history">
</a>

<p align="center">
  <strong>How agents learn from past work</strong><br>
  Search offline by keyword or meaning. Trace callers and spot flaky tests.<br>
  When an error returns, Paragma shows the recorded fix.<br>
  Agents can save lessons and repeatable workflows in each project’s <a href="GUIDE.md#project-skills">skills folder</a>.
</p>

<p align="center">
  <strong><a href="GUIDE.md#data-controls">Autonomous mode</a> (optional)</strong><br>
  Paragma can organize notes, record decisions and track completed tasks in the background.<br>
  You choose which data the model can see. <code>pg setup --autonomy status</code> shows your settings.
</p>

<a href="GUIDE.md#sync-and-backups">
  <img src=".github/assets/sync.svg" width="100%" alt="Optional sync between computers via Git, cloud folders or WebDAV">
</a>

<p align="center">
  <strong>Sync and backups</strong><br>
  Keep projects local or sync selected ones through Git, cloud folders or WebDAV.<br>
  Review conflicts, schedule daily backups and restore from a verified archive.
</p>

---

<p align="center">
  <a href="GUIDE.md#commands">CLI</a> &nbsp;·&nbsp; Rust &nbsp;·&nbsp; Windows, macOS and Linux &nbsp;·&nbsp;
  <a href="GUIDE.md#data-controls">Data controls</a> &nbsp;·&nbsp;
  <a href="LICENSE">MIT</a>
</p>
