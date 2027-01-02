//! pg: Paragma, memory for coding agents.

#![cfg_attr(test, allow(clippy::disallowed_methods, reason = "tests make their own throwaway files"))]

mod advisor;
mod agents;
mod cli;
mod code;
mod damage;
mod db;
mod docs;
mod embed;
mod index;
mod kernel;
mod libs;
mod note;
mod output;
mod program;
mod project;
mod record;
mod safe;
mod search;
mod settings;
mod shell;
mod skills;
mod state;
mod sync;
mod terminal;
mod testrun;
mod ui;
mod upgrade;

#[cfg(all(test, paragma_local))]
#[rustfmt::skip]
mod robust_tests;

fn main() -> std::process::ExitCode {
    output::mark("start");
    quiet_when_output_closes();
    let code = cli::run();
    output::mark("end");
    code
}

/// An agent that pipes pg into `head` closes the output early: pg stops
/// there without a panic message (its work is done before it prints).
fn quiet_when_output_closes() {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let text = info
            .payload()
            .downcast_ref::<String>()
            .map(String::as_str)
            .or_else(|| info.payload().downcast_ref::<&str>().copied())
            .unwrap_or("");
        if text.starts_with("failed printing to stdout") {
            std::process::exit(0);
        }
        default(info);
    }));
}
