//! Independent calls rendezvous in a local database. Only a stage's
//! counters are persisted, never the command, output or secret arguments.
//! A batch already knows all members and uses an in-memory barrier instead.

use super::{Cli, Command, USAGE, batch, fail};
use anyhow::{Result, bail};
use clap::Parser;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant};

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Order {
    group: String,
    step: u32,
    width: Option<u32>,
}

impl std::str::FromStr for Order {
    type Err = String;

    fn from_str(raw: &str) -> Result<Self, String> {
        let (group, numbers) = raw.split_once(':').unwrap_or(("", raw));
        if group.len() > 64
            || raw.starts_with(':')
            || !group.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        {
            return Err("use a short group name with letters, digits, dots, dashes or underscores".into());
        }
        let (step, width) = numbers.split_once('/').map_or((numbers, None), |(s, w)| (s, Some(w)));
        let number = |n: &str| {
            n.parse::<u32>()
                .ok()
                .filter(|&v| v > 0 && v <= 65535)
                .ok_or_else(|| "use --order [GROUP:]STEP[/COUNT], starting at 1".to_string())
        };
        Ok(Self { group: group.into(), step: number(step)?, width: width.map(number).transpose()? })
    }
}

struct Ticket {
    db: Connection,
    id: i64,
}

// pg run exits with the program's status, so it settles its own ticket.
thread_local! {
    static CURRENT: std::cell::RefCell<Option<Ticket>> = const { std::cell::RefCell::new(None) };
}

pub(super) fn complete(ok: bool) -> Result<()> {
    if let Some(ticket) = CURRENT.take() {
        let changed = ticket.db.execute(
            "UPDATE stages SET done=done+1, failed=failed OR ?1, at=unixepoch() WHERE id=?2",
            params![!ok, ticket.id],
        )?;
        if changed == 0 {
            bail!("the order group expired while the command was running");
        }
    }
    Ok(())
}

pub(super) fn dispatch(cli: Cli) -> Result<()> {
    let Some(order) = &cli.order else { return super::dispatch(cli) };
    if matches!(cli.command.as_ref(), Some(Command::Read(a)) if a.attachment) {
        return Err(fail(USAGE, "--attachment cannot be combined with --order"));
    }
    if matches!(cli.command, None | Some(Command::Mcp(_) | Command::Hook(_))) {
        return Err(fail(USAGE, "give --order to individual commands or tools"));
    }
    let cx = super::context(cli.project.as_deref(), cli.budget)?;
    let conversation = crate::state::conversation::key();
    if conversation.is_empty() && order.group.is_empty() {
        return Err(fail(USAGE, "no session ID: use a unique group, e.g. --order build42:1"));
    }
    let group = order.group.clone();
    let scope = |project: Option<&crate::project::Project>| {
        serde_json::to_string(&(conversation, project.map(|p| &p.name), &cx.cwd, &group))
    };
    let first_open = cx.project.is_none() && matches!(cli.command, Some(Command::Open(_)));
    let budget = cli.budget;
    let mut db = crate::db::open(&cx.home.root.join("orders.db"))?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS stages(
        id INTEGER PRIMARY KEY AUTOINCREMENT, scope TEXT UNIQUE NOT NULL,
        step INTEGER NOT NULL, width INTEGER NOT NULL, started INTEGER NOT NULL,
        done INTEGER NOT NULL DEFAULT 0, failed INTEGER NOT NULL DEFAULT 0, at INTEGER NOT NULL
    )",
    )?;
    let id = order.enter(&mut db, || {
        // A later command can arrive before the first open links this folder.
        if cx.project.is_none() && order.step > 1 {
            return Ok(scope(super::context(None, budget)?.project.as_ref())?);
        }
        Ok(scope(cx.project.as_ref())?)
    })?;
    CURRENT.set(Some(Ticket { db, id }));
    let result = super::dispatch(cli);
    if first_open && let Some(project) = super::context(None, budget)?.project {
        // Transfer this ticket while it is still pending. Never overwrite
        // another conversation's stage or an existing named chain.
        let linked = scope(Some(&project))?;
        CURRENT.with_borrow(|ticket| -> Result<()> {
            if let Some(ticket) = ticket {
                ticket.db.execute("UPDATE stages SET scope=?1 WHERE id=?2", params![linked, id])?;
            }
            Ok(())
        })?;
    }
    let empty = result
        .as_ref()
        .err()
        .and_then(|e| e.downcast_ref::<super::Exit>())
        .is_some_and(|e| e.code == super::NOTHING_FOUND);
    complete(result.is_ok() || empty)?;
    result
}

struct Stage {
    id: i64,
    step: u32,
    width: u32,
    started: u32,
    done: u32,
    failed: bool,
    age: i64,
}

enum Transition {
    Start,
    Join(i64),
    Wait(Duration),
}

impl Order {
    fn transition(&self, previous: Option<Stage>) -> Result<Transition> {
        let missing = Transition::Wait(Duration::from_secs(10));
        let Some(stage) = previous else {
            return Ok(if self.step == 1 { Transition::Start } else { missing });
        };
        let step = stage.step;
        let running = stage.started > stage.done;
        if self.step == step && stage.started < stage.width {
            if stage.width != self.width.unwrap_or(1) || stage.failed {
                bail!("order {step} failed or has a different member count");
            }
            return Ok(Transition::Join(stage.id));
        }
        if self.step == 1 && self.group.is_empty() && !running && (stage.done == stage.width || stage.failed) {
            return Ok(Transition::Start);
        }
        if self.step <= step {
            bail!("order {} already started; use a fresh group name", self.step);
        }
        if stage.failed {
            bail!("order {step} failed; order {} not started", self.step);
        }
        if running {
            return Ok(Transition::Wait(Duration::from_secs(600)));
        }
        if stage.age > 60 {
            bail!("stale order group; use a fresh group name");
        }
        Ok(if self.step == step + 1 && stage.done == stage.width { Transition::Start } else { missing })
    }

    fn enter(&self, db: &mut Connection, resolve: impl Fn() -> Result<String>) -> Result<i64> {
        let start = Instant::now();
        let width = self.width.unwrap_or(1);
        db.execute("DELETE FROM stages WHERE at < unixepoch()-86400", [])?;
        loop {
            let scope = resolve()?;
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let prev = tx
                .query_row(
                    "SELECT id,step,width,started,done,failed,unixepoch()-at FROM stages WHERE scope=?1",
                    [&scope],
                    |r| {
                        Ok(Stage {
                            id: r.get(0)?,
                            step: r.get(1)?,
                            width: r.get(2)?,
                            started: r.get(3)?,
                            done: r.get(4)?,
                            failed: r.get(5)?,
                            age: r.get(6)?,
                        })
                    },
                )
                .optional()?;
            let timeout = match self.transition(prev)? {
                Transition::Wait(timeout) => timeout,
                Transition::Join(id) => {
                    tx.execute("UPDATE stages SET started=started+1, at=unixepoch() WHERE id=?1", [id])?;
                    tx.commit()?;
                    return Ok(id);
                }
                Transition::Start => {
                    tx.execute(
                        "INSERT OR REPLACE INTO stages(scope,step,width,started,at) VALUES (?1,?2,?3,1,unixepoch())",
                        params![scope, self.step, width],
                    )?;
                    let id = tx.last_insert_rowid();
                    tx.commit()?;
                    return Ok(id);
                }
            };
            drop(tx);
            // Never sleep with a write lock. A late predecessor may not
            // exist at all. Give an already running command more time.
            if start.elapsed() >= timeout {
                bail!("order {} timed out waiting for earlier commands", self.step);
            }
            std::thread::sleep(Duration::from_millis(60));
        }
    }
}

type Item = (usize, Vec<String>);
type Stages = BTreeMap<u32, Vec<Item>>;

/// Split out the one global option, leaving payloads such as
/// "run -- program --order 2" and "write --rule --order" untouched.
fn split(args: &[String]) -> Result<Option<(Order, Vec<String>)>> {
    if !args.iter().take_while(|s| *s != "--").any(|s| s == "--order" || s.starts_with("--order=")) {
        return Ok(None);
    }
    let parsed = Cli::try_parse_from(std::iter::once("pg").chain(args.iter().map(String::as_str)))?;
    let Some(order) = parsed.order else { return Ok(None) };
    let mut rest = args.to_vec();
    let mut candidates = rest.iter().take_while(|s| *s != "--").enumerate().filter_map(|(i, s)| {
        let value = if s == "--order" { rest.get(i + 1)?.as_str() } else { s.strip_prefix("--order=")? };
        (value.parse::<Order>().ok()? == order).then_some(i)
    });
    let Some(at) = candidates.next() else { bail!("missing order value") };
    if candidates.next().is_some() {
        bail!("ambiguous --order argument; use --option=value for literal text");
    }
    let n = if rest[at] == "--order" { 2 } else { 1 };
    rest.drain(at..at + n);
    Ok(Some((order, rest)))
}

pub(super) fn batch_ordered(cwd: &Path, commands: &[Vec<String>]) -> Result<Option<Vec<(i32, String)>>> {
    let mut groups: BTreeMap<String, Stages> = BTreeMap::new();
    let mut plain = Vec::new();
    let mut widths = Vec::new();
    for (i, c) in commands.iter().enumerate() {
        match split(c)? {
            Some((order, args)) => {
                if order.width.is_some() {
                    widths.push(order.clone());
                }
                groups.entry(order.group).or_default().entry(order.step).or_default().push((i, args));
            }
            None => plain.push((i, c.clone())),
        }
    }
    if groups.is_empty() {
        return Ok(None);
    }
    for order in widths {
        if Some(groups[&order.group][&order.step].len() as u32) != order.width {
            bail!("wrong member count at order {}", order.step);
        }
    }
    for stages in groups.values() {
        if stages.keys().copied().ne(1..=stages.len() as u32) {
            bail!("orders must start at 1 and have no gaps");
        }
    }
    let mut out = vec![(7, "earlier order failed; command not started".to_string()); commands.len()];
    std::thread::scope(|scope| {
        let mut jobs = Vec::new();
        for stages in groups.into_values() {
            jobs.push(scope.spawn(move || {
                let mut completed = Vec::new();
                for stage in stages.into_values() {
                    let expected = stage.len();
                    let results = std::thread::scope(|workers| {
                        let jobs: Vec<_> = stage
                            .into_iter()
                            .map(|(i, args)| workers.spawn(move || (i, batch::pg(cwd, &args))))
                            .collect();
                        jobs.into_iter().filter_map(|job| job.join().ok()).collect::<Vec<_>>()
                    });
                    let failed = results.len() != expected
                        || results.iter().any(|(i, (code, _))| batch::failed(&commands[*i], *code));
                    completed.extend(results);
                    if failed {
                        break;
                    }
                }
                completed
            }));
        }
        let (indices, rest): (Vec<_>, Vec<_>) = plain.into_iter().unzip();
        for (i, value) in indices.into_iter().zip(batch::run_regular(cwd, &rest)) {
            out[i] = value;
        }
        for job in jobs {
            for (i, value) in job.join().unwrap_or_default() {
                out[i] = value;
            }
        }
    });
    Ok(Some(out))
}
