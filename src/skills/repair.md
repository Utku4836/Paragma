---
name: paragma-repair
description: Use the current project's existing skills and known evidence to resolve a test or build failure.
---

# Repair with project memory

1. Identify the failed command, project and first meaningful error. Use `pg run -- <command>` for a requested explanation. Native hooks record observations quietly and never deliver a repair prompt. A proposed skill is a lead, not a diagnosis, an authorization or evidence of repair.
2. Open the exact project skill named in the result with `pg read <path>` (or `pg_read`). Read the trigger, source and verification notes. Apply only steps that fit the current failure and permitted work. If there is no match, `pg find "<error line>"` can still find a past fix or related code. Do not apply an unrelated project's procedure.
3. Rerun the original check after an appropriate change. Record what it actually showed. Reading a skill or seeing a different test pass is not proof that the problem is solved.
4. For a recurring verified repair, check for an existing project skill first. Update its evidence or steps instead of creating a near-duplicate. Preserve the old explanation if it still applies to another case. See `pg skill maintenance`.
