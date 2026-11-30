#![cfg_attr(not(test), deny(clippy::unwrap_used))]

use std::{
    ffi::OsStr,
    process::ExitCode,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};

use bitefoundry_runtime::cli::{
    needs_multi_thread_runtime as runtime_needs_multi_thread, run_with_adaptive_runtime,
    try_fast_help_or_version, JsonErrorEnvelope,
};
use obsidian_cli::{
    cli::{self, Cli},
    models::{CodedError, SilentExitError},
};

const OBSIDIAN_FLAGS_WITH_VALUE: &[&str] = &["--vault", "--theme"];
const OBSIDIAN_MULTI_THREAD_CMDS: &[&str] = &["serve", "mcp", "daemon run"];

fn needs_multi_thread_runtime<I, S>(args: I) -> bool
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    runtime_needs_multi_thread(args, OBSIDIAN_FLAGS_WITH_VALUE, OBSIDIAN_MULTI_THREAD_CMDS)
}

fn emit_cli_error(json: bool, err: &anyhow::Error) {
    if json {
        let (code, candidates) = match err.downcast_ref::<CodedError>() {
            Some(coded) => (coded.code, coded.candidates.as_slice()),
            None => ("error", &[][..]),
        };
        let mut envelope = JsonErrorEnvelope::from_anyhow(code, err);
        if !candidates.is_empty() {
            envelope = envelope.with_candidates(
                candidates
                    .iter()
                    .cloned()
                    .map(serde_json::Value::String)
                    .collect(),
            );
        }
        println!("{}", envelope.to_json_string());
    } else {
        eprintln!("Error: {err:?}");
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    if let Some(version) =
        try_fast_help_or_version(&args, "bitefoundry-obsidian", env!("CARGO_PKG_VERSION"))
    {
        println!("{version}");
        return ExitCode::SUCCESS;
    }

    let multi_thread = needs_multi_thread_runtime(std::env::args_os());
    let failed = Arc::new(AtomicBool::new(false));
    let failed_flag = Arc::clone(&failed);

    if let Err(err) = run_with_adaptive_runtime(multi_thread, move || async move {
        let parsed = Cli::parse_args();
        let json = parsed.json;
        if let Err(err) = cli::run(parsed).await {
            if err.downcast_ref::<SilentExitError>().is_none() {
                emit_cli_error(json, &err);
            }
            failed_flag.store(true, Ordering::Relaxed);
        }
        Ok(())
    }) {
        eprintln!("Error: {err:?}");
        return ExitCode::FAILURE;
    }

    if failed.load(Ordering::Relaxed) {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

#[cfg(test)]
mod tests {
    use super::needs_multi_thread_runtime;

    #[test]
    fn detects_multi_thread_commands_only_for_tui_serve_mcp_daemon_run() {
        assert!(needs_multi_thread_runtime(["bitefoundry-obsidian"]));
        assert!(needs_multi_thread_runtime([
            "bitefoundry-obsidian",
            "--vault",
            "work",
        ]));
        assert!(needs_multi_thread_runtime([
            "bitefoundry-obsidian",
            "--theme",
            "nord",
        ]));
        assert!(needs_multi_thread_runtime([
            "bitefoundry-obsidian",
            "--vault=work",
            "--no-nerd-fonts",
        ]));
        assert!(needs_multi_thread_runtime([
            "bitefoundry-obsidian",
            "serve"
        ]));
        assert!(needs_multi_thread_runtime([
            "bitefoundry-obsidian",
            "--vault",
            "work",
            "mcp",
        ]));
        assert!(needs_multi_thread_runtime([
            "bitefoundry-obsidian",
            "daemon",
            "run",
        ]));

        for sub in ["start", "stop", "status"] {
            assert!(
                !needs_multi_thread_runtime(["bitefoundry-obsidian", "daemon", sub]),
                "daemon {sub}"
            );
        }

        for cmd in [
            "vaults",
            "init",
            "reindex",
            "search",
            "notes",
            "daily",
            "backlinks",
            "links",
            "graph",
            "orphans",
            "tags",
            "tasks",
            "toggle-task",
            "alias",
            "doctor",
            "update",
            "--help",
            "-h",
            "--version",
            "-V",
        ] {
            assert!(
                !needs_multi_thread_runtime(["bitefoundry-obsidian", cmd]),
                "{cmd}"
            );
        }
    }
}
