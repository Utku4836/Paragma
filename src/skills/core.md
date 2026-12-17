Paragma keeps this project's decisions, rules, open work, known fixes, skills and notes. Keep project work in the linked project; do not assume notes from another project apply.

- Start a new project in its working directory with `pg open <name> --goal "..."` (add `--step` and `--decision` as needed). In an already linked project, resume with `pg open`. Read the brief and check the next open step.
- On an error, open a matching project skill before retrying. Read its trigger and checks, apply only the relevant approved steps, then rerun the original check. If no skill matches, use `pg find "<error or symbol>"` for known fixes and verify your own diagnosis. `pg skill repair` shows the workflow.
- Use `pg run -- <command>` for trusted builds and tests. `pg read <symbol>` shows callers and relevant tests before code changes. Parallelize independent lookups; preserve dependencies with `pg batch` and `--order`.
- At the start, if personal context matters, use `pg personal find "<topic>"` and `pg personal show <id>` for current, relevant information only. Keep user-stated personal facts, tastes, likes, and dislikes in Personal Brain, not project records. Save only at the owner's request with `pg personal add - --origin stated --source "<brief source>"` (local standard input); do not collect or preload personal information. Honor existing outbound sharing permissions before sending it to a model provider.
- Save useful decisions, rules and verified fixes with `pg write`. Link the reason or evidence. For a recurring task or failure, update the matching project skill rather than making a copy. Project skills live in `<project>-skills/`.
- Keep credentials out of notes, chat and command arguments. Use `pg write --secret "<title>" -` from a trusted local input when authorized.
- Coordinate with `pg steps --take` and `pg write --tell`. Use `pg finish` to record an explicit handoff and completed steps. Do not mark work done without evidence.
- Correct outdated records by superseding them; preserve useful history. Use `pg undo` to inspect or reverse supported automatic changes.

More: `pg skill coding`, `pg skill projects`, `pg skill knowledge`, `pg skill maintenance`.
