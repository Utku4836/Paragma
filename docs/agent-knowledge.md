# Following the evidence

Open the linked project with `pg open`. The focus names a current decision,
its Decision and Why sections, the next open plan step, and any question waiting
for input, subject to the output budget. A missing reason stays missing.
A possible conflict asks the reader to inspect the two records rather than
picking the newer one. A new conversation uses the project records, not an
old chat transcript. A brief does not create a handoff.

## Inspect one hop

```sh
pg link --graph n1
pg link --graph n1 --to d2 --relation supports
pg link --graph d2
pg link --graph n1 --to d2 --relation supports --unlink
```

Relations are `supports`, `depends-on`, `relates-to`, and `follows`. A
recorded relation points **from** the first record **to** the second.
It is stored once in the origin note's properties. A backlink identifies
that same source. A file card in a note is a recorded inclusion: inspect its
`file:…` reference to see the owner. An explicit `[[n1]]` in a plan step
is readable in both directions: `pg link --graph step:1` shows its records.
A missing target remains unresolved.
Local stdio clients can inspect the same record relationships with
`pg_read({"target":"n1","graph":true})`. This read-only view omits managed file
cards; it cannot grant, revoke or alter links. The hosted catalog does not
expose this local graph. Passing `--suggestions` also shows inferred candidates. Similar wording or
an appearance in the same session is not proof of a dependency.

## Share one record with another local project

In the **source** project:

```sh
pg link --share d2 --with-project design --views graph,find,brief
```

In **design**:

```sh
pg link --graph bridges
pg find --bridges "color policy"
pg open
```

In the source project, revoke all three views for that record with:

```sh
pg link --unshare d2 --with-project design
```

Without `--views`, only graph inspection is granted. Each result names its
source project and record. Existing source text is read on demand. After
the source changes, the bridge no longer returns it until explicitly re-shared.
Revocation prevents future results; it cannot erase text already returned
to a client. Grants are device-local and one-way. They cannot traverse another
grant or share User memory, skills, setup instructions, attachments, or recognized credential material.
They do not authorize uploads or hosted MCP access. The owner can still select
another local project directly using existing CLI commands.

The brief distinguishes a suggestion shown from a source actually opened or
an outcome an agent reported. If Decision recommends a next step, the brief
cites an existing handoff. A ranking or reported use does not verify the claim. Retrying, changing an existing
permission, or accepting an action remains subject to the existing gates.
