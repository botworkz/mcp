//! What a tool can get to: its checkout, a home of its own, itself, and the system's programs and
//! libraries. A commit can name any path, in a file's words or by a link, and a tool that follows
//! it gets nothing there. By the kernel's Landlock, which needs no root.

use anyhow::ensure;
use landlock::{
    path_beneath_rules, Access, AccessFs, CompatLevel, Compatible, Ruleset, RulesetAttr,
    RulesetCreatedAttr, RulesetStatus, Scope, ABI,
};
use std::path::{Path, PathBuf};

/// The first that holds a file's end too, from Linux 6.2 on. One without it isn't enough.
const NEEDS: ABI = ABI::V3;

/// The first that holds signals and abstract sockets too, from Linux 6.12 on.
const BETTER: ABI = ABI::V6;

/// To read and to start. Not `/proc`, where the server's own process is, and of `/etc` only what
/// starting a program takes.
const SYSTEM: [&str; 9] = [
    "/usr",
    "/bin",
    "/lib",
    "/lib64",
    "/etc/alternatives",
    "/etc/ld.so.cache",
    "/dev/null",
    "/dev/urandom",
    "/dev/zero",
];

/// For this thread, and for all that it starts from now on. Nothing undoes it, and if it can't be
/// had, that is an error: nothing may be started without it. Only its hold on signals and on
/// abstract sockets may be missing.
pub fn shut_in(reads: &[PathBuf], writes: &[&Path]) -> anyhow::Result<()> {
    shut(reads, writes, true).or_else(|_| shut(reads, writes, false))
}

fn shut(reads: &[PathBuf], writes: &[&Path], better: bool) -> anyhow::Result<()> {
    let read = AccessFs::from_read(NEEDS);
    // Nothing is started from what a commit has, or a tool has written.
    let write = AccessFs::from_all(NEEDS) & !AccessFs::Execute;
    let system = SYSTEM.iter().filter(|path| Path::new(path).exists());
    let mut rules = Ruleset::default()
        .set_compatibility(CompatLevel::HardRequirement)
        .handle_access(AccessFs::from_all(NEEDS))?;
    if better {
        rules = rules.scope(Scope::from_all(BETTER))?;
    }
    let done = rules
        .create()?
        .add_rules(path_beneath_rules(system, read))?
        .add_rules(path_beneath_rules(["/dev/null"], write))?
        .add_rules(path_beneath_rules(reads, read))?
        .add_rules(path_beneath_rules(writes, write))?
        .restrict_self()?;
    ensure!(
        done.ruleset == RulesetStatus::FullyEnforced,
        "the kernel did less than was asked"
    );
    Ok(())
}
