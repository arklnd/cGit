//! `cGit --check-update` and `cGit --update`.
//!
//! These are flags rather than a subcommand because the first argument of cGit is a folder: a
//! repository that happens to be called `update` must stay openable.

use std::io::Write;
use std::path::PathBuf;

use semver::Version;

use super::{Channel, Endpoints, InstallSource, check, current_version, newer_than};
use crate::settings::Settings;

pub const USAGE: &str = "    cGit --check-update [--channel stable|pre-release]
    cGit --update [--channel stable|pre-release]";

/// Is this first argument one of ours?
pub fn wants(arg: &str) -> bool {
    matches!(arg, "--update" | "--check-update")
}

struct Args {
    apply: bool,
    channel: Option<Channel>,
}

fn parse(args: &[String]) -> Result<Args, String> {
    let apply = match args.first().map(String::as_str) {
        Some("--update") => true,
        Some("--check-update") => false,
        _ => return Err("expected --update or --check-update".to_string()),
    };
    let mut channel = None;
    let mut rest = args[1..].iter();
    while let Some(arg) = rest.next() {
        let value = match arg.as_str() {
            "--channel" => match rest.next() {
                Some(v) => v.as_str(),
                None => return Err("--channel needs a value: stable or pre-release".to_string()),
            },
            other => match other.strip_prefix("--channel=") {
                Some(v) => v,
                None => return Err(format!("unexpected argument '{other}'")),
            },
        };
        channel = Some(
            Channel::parse(value)
                .ok_or_else(|| format!("unknown channel '{value}': use stable or pre-release"))?,
        );
    }
    Ok(Args { apply, channel })
}

/// Everything the command needs from the outside, so it can run against a local server.
#[cfg_attr(not(feature = "self-update"), allow(dead_code))]
pub struct Context {
    pub ep: Endpoints,
    pub source: InstallSource,
    pub exe: PathBuf,
    pub target: String,
    pub cache: Option<PathBuf>,
    pub current: Version,
}

/// Run the command for real; returns the exit status.
pub fn run(args: &[String]) -> i32 {
    let parsed = match parse(args) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("cGit: {e}\n\nUSAGE:\n{USAGE}");
            return 2;
        }
    };
    let settings_path = Settings::default_path();
    let settings = settings_path
        .as_deref()
        .map(Settings::load)
        .unwrap_or_default();
    let (Some(current), Ok(exe)) = (current_version(), std::env::current_exe()) else {
        eprintln!("cGit: cannot tell which version or which file this is");
        return 1;
    };
    let ctx = Context {
        ep: Endpoints::default(),
        source: InstallSource::detect(),
        exe,
        target: super::TARGET.to_string(),
        cache: super::cache_path(settings_path.as_deref()),
        current,
    };
    let channel = parsed.channel.unwrap_or(settings.update_channel);
    run_with(
        parsed.apply,
        channel,
        &ctx,
        &mut std::io::stdout(),
        &mut std::io::stderr(),
    )
}

pub fn run_with(
    apply: bool,
    channel: Channel,
    ctx: &Context,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    // the user asked, so always ask GitHub (and refresh the cache for the next start)
    let releases = match check(ctx.cache.as_deref(), true, &ctx.ep).releases {
        Ok(r) => r,
        Err(e) => {
            let _ = writeln!(err, "cGit: could not check for updates: {e}");
            return 1;
        }
    };
    let current = &ctx.current;
    let Some(release) = newer_than(current, &releases, channel) else {
        let _ = writeln!(
            out,
            "cGit {current} is up to date ({} channel).",
            channel.key()
        );
        // the channel is the saved setting unless a flag says otherwise: when it is not the one
        // that was meant, say what the other one has instead of leaving it at "up to date"
        if channel == Channel::Stable
            && !matches!(ctx.source, InstallSource::Managed(_))
            && let Some(pre) = newer_than(current, &releases, Channel::Prerelease)
        {
            let _ = writeln!(
                out,
                "The pre-release channel has cGit {}: {}",
                pre.version,
                ctx.source.advice_for(pre)
            );
        }
        return 0;
    };

    if !apply {
        let _ = writeln!(
            out,
            "cGit {} is available (this is {current}): {}\n{}",
            release.version,
            ctx.source.advice_for(release),
            release.url()
        );
        return 0;
    }
    if !ctx.source.can_self_update() {
        let _ = writeln!(
            err,
            "cGit {} is available. This copy was installed with {}, so it is not replaced from here: {}.",
            release.version,
            ctx.source.describe(),
            ctx.source.advice_for(release)
        );
        return 1;
    }
    update(release, current, ctx, out, err)
}

#[cfg(feature = "self-update")]
fn update(
    release: &super::Release,
    current: &Version,
    ctx: &Context,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let mut say = |step: &str| {
        let _ = writeln!(out, "{step}");
    };
    match super::apply::update_to(release, &ctx.ep, &ctx.target, &ctx.exe, &mut say) {
        Ok(()) => {
            let _ = writeln!(
                out,
                "Updated cGit {current} to {}. Start cGit again to use it.",
                release.version
            );
            0
        }
        Err(e) => {
            let _ = writeln!(err, "cGit: the update failed: {e}");
            1
        }
    }
}

#[cfg(not(feature = "self-update"))]
fn update(
    _: &super::Release,
    _: &Version,
    _: &Context,
    _: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let _ = writeln!(err, "cGit: this build was made without update support");
    1
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn the_flags_are_recognised() {
        assert!(wants("--update"));
        assert!(wants("--check-update"));
        assert!(!wants("update"), "a folder called update is still a folder");
        assert!(!wants("--help"));
    }

    #[test]
    fn arguments_are_parsed() {
        let a = parse(&args(&["--update"])).unwrap();
        assert!(a.apply && a.channel.is_none());
        let a = parse(&args(&["--check-update", "--channel", "pre"])).unwrap();
        assert!(!a.apply);
        assert_eq!(a.channel, Some(Channel::Prerelease));
        let a = parse(&args(&["--update", "--channel=stable"])).unwrap();
        assert_eq!(a.channel, Some(Channel::Stable));

        assert!(parse(&args(&["--update", "--channel"])).is_err());
        assert!(parse(&args(&["--update", "--channel", "nightly"])).is_err());
        assert!(parse(&args(&["--update", "now"])).is_err());
    }
}
