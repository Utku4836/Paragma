Paragma keeps this project's decisions, rules, open work, known fixes, skills and notes. Keep project work in the linked project; notes named `other:n3` come from a project this one is linked to (`pg link --with <project>`).

- Start a new project in its working directory with `pg open <name> --goal "..."` (add `--step` and `--decision` as needed). In an already linked project, resume with `pg open`. Read the brief and check the next open step.
- On an error, open a matching project skill before retrying. Read its trigger and checks, apply only the relevant approved steps, then rerun the original check. If no skill matches, use `pg find "<error or symbol>"` for known fixes and verify your own diagnosis.
- Use `pg run -- <command>` for trusted builds and tests. `pg read <symbol>` shows callers and relevant tests before code changes. Send independent lookups together; put commands that depend on each other in one `pg batch`, in order.
- When personal context matters, use `pg find --user "<topic>"` and `pg read --user <id>` for only the relevant current information. Store user-stated personal facts, likes, dislikes and preferences in User, not project records. Save only at the owner's request with `pg write --user - --source "<brief source>"` (stdin); do not collect or preload. Honor existing outbound sharing permissions.
- Save useful decisions, rules and verified fixes with `pg write`. Link the reason or evidence. For a recurring task or failure, update the matching project skill rather than making a copy. Project skills live in `<project>-skills/`; start one with "When: ..." and "Not when: ...", and ask the owner before a new one.
- Keep credentials out of notes, chat and command arguments. When you need one, run `pg write --secret "<title>"`: a window opens, the owner pastes it, and you use it as `$NAME` in `pg run -- <command>`.
- Coordinate with `pg steps --take` and `pg write --tell`. Record a handoff with `pg finish` only when the owner requests it. Project activity is not a handoff. Do not mark work done without evidence.
- Correct outdated records by superseding them; preserve useful history. Use `pg undo` to inspect or reverse supported automatic changes.

How to use a command well: `pg <command> --help`. How things are done in this project: `pg skill`.
