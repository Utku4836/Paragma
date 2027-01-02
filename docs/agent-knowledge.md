# Following the evidence

Open the linked project with `pg open`. The focus names a current decision,
its Decision and Why sections, the next open plan step, and any question waiting
for input, subject to the output budget. A missing reason stays missing.
A possible conflict asks the reader to inspect the two records rather than
picking the newer one. A new conversation uses the project records, not an
old chat transcript. In normal or economical mode, `pg open` may write a
handoff for another conversation that recorded changes, then went quiet
without `pg finish`. It uses local recorded work and commits, marks the
handoff as "written by pg" and offers `pg undo`. This is not a transcript or
proof that the work is complete. Manual mode does not write these automatic
handoffs.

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
cards; it cannot grant, revoke or alter links. The owner can pass
`--suggestions` to `pg link --graph` to show inferred candidates. Similar
wording or an appearance in the same session is not proof of a dependency.

## Let one local project hear another

In the project that should hear another one, for example `design`:

```sh
pg link --with api
pg link
pg find "color policy"
pg open
```

This is a one-way bridge to another project's searchable notes, fixes and
skills, including indexed attachment excerpts and metadata where present.
It is not a single-record or revision-specific grant. Search results name the
source project and record (for example `api:n3`) and give the receiving
project's own notes more weight. Nothing is copied; the bridge hears the
source as it is now, not as it was when the bridge was created. Add `--both`
to `pg link --with api` if both projects should hear each other.

To stop hearing that project, in `design`:

```sh
pg link --without api
```

Use `--both` with `--without` to remove both directions. A bridge does not
follow the other project's bridges. The receiving project's selection is
kept in its project note, so it travels with that note when project sync is
configured. Up to eight other projects are heard at a time. User memory and
`.env` files do not cross a bridge. The bridge itself does not grant the
separately configured file-original or edit tools.

A bridge is not an access-control boundary. Removing it stops future bridge
results; it cannot retract text a client has already seen, and an owner can
still explicitly select another local project with existing CLI commands.
Single-record `--share` and `--unshare` are no longer supported; old grants
are not used by the current bridge system. See the [bridge guide](../GUIDE.md#bridges-between-projects).

The brief distinguishes a suggestion shown from a source actually opened or
an outcome an agent reported. A ranking or reported use does not verify the
claim.
