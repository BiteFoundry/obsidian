//! Opt-in shell alias generation (`alias snippet`) and idempotent profile management (`alias install/uninstall/status`).

mod cmd;
mod profile;
#[cfg(test)]
mod tests;

use std::{env, path::PathBuf};

use anyhow::{bail, Result};
use clap::{Subcommand, ValueEnum};

pub use cmd::cmd_alias;
pub use profile::{
    default_profile_paths, extract_managed_block, find_path_collision, remove_managed_block,
    upsert_managed_block,
};

pub const DEFAULT_OBSIDIAN_ALIAS: &str = "ob";
const TARGET_BIN: &str = "bitefoundry-obsidian";

const BLOCK_START: &str = "# >>> bitefoundry obsidian alias >>>";
const BLOCK_END: &str = "# <<< bitefoundry obsidian alias <<<";

const RESERVED_NAMES: &[&str] = &[
    "bitefoundry-obsidian",
    "if",
    "then",
    "else",
    "elif",
    "fi",
    "for",
    "in",
    "do",
    "done",
    "while",
    "until",
    "case",
    "esac",
    "function",
    "return",
    "exit",
    "end",
    "begin",
    "switch",
    "param",
    "break",
    "continue",
    "cd",
    "ls",
    "pwd",
    "echo",
    "export",
    "set",
    "unset",
    "alias",
    "unalias",
    "source",
    "eval",
    "exec",
    "test",
    "true",
    "false",
];

#[derive(ValueEnum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellKind {
    #[value(aliases = ["pwsh", "ps"])]
    Powershell,
    Zsh,
    Bash,
    Fish,
    Tcsh,
    Csh,
    #[value(aliases = ["dash", "ash", "ksh"])]
    Sh,
}

impl ShellKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ShellKind::Powershell => "powershell",
            ShellKind::Zsh => "zsh",
            ShellKind::Bash => "bash",
            ShellKind::Fish => "fish",
            ShellKind::Tcsh => "tcsh",
            ShellKind::Csh => "csh",
            ShellKind::Sh => "sh",
        }
    }
}

#[derive(Subcommand, Debug)]
pub enum AliasCommand {
    /// Install an opt-in short shell alias (default: `ob` -> `bitefoundry-obsidian`) into your shell profile.
    Install {
        /// Target shell (auto-detected if omitted).
        #[arg(long, value_enum)]
        shell: Option<ShellKind>,
        /// Explicit shell profile file path.
        #[arg(long)]
        profile: Option<PathBuf>,
        /// Alias name for `bitefoundry-obsidian`.
        #[arg(long, default_value = DEFAULT_OBSIDIAN_ALIAS)]
        name: String,
        /// Define the alias even if another command with the same name exists on PATH.
        #[arg(long)]
        force: bool,
        /// Preview the profile path and managed block without modifying any file.
        #[arg(long = "dry-run")]
        dry_run: bool,
    },
    /// Remove the managed BiteFoundry Obsidian alias block from your shell profile.
    Uninstall {
        /// Target shell (auto-detected if omitted).
        #[arg(long, value_enum)]
        shell: Option<ShellKind>,
        /// Explicit shell profile file path.
        #[arg(long)]
        profile: Option<PathBuf>,
        /// Preview removal without modifying any file.
        #[arg(long = "dry-run")]
        dry_run: bool,
    },
    /// Show profile path, installation status, and PATH collision checks.
    Status {
        /// Target shell (auto-detected if omitted).
        #[arg(long, value_enum)]
        shell: Option<ShellKind>,
        /// Explicit shell profile file path.
        #[arg(long)]
        profile: Option<PathBuf>,
        /// Alias name to check for PATH collisions.
        #[arg(long, default_value = DEFAULT_OBSIDIAN_ALIAS)]
        name: String,
    },
    /// Print the shell initialization snippet defining the short alias (for `eval` / `Invoke-Expression`).
    #[command(visible_alias = "init")]
    Snippet {
        /// Target shell (auto-detected if omitted).
        #[arg(value_enum)]
        shell: Option<ShellKind>,
        /// Alias name for `bitefoundry-obsidian`.
        #[arg(long, default_value = DEFAULT_OBSIDIAN_ALIAS)]
        name: String,
        /// Define the alias even if another command with the same name exists on PATH.
        #[arg(long)]
        force: bool,
    },
}

pub fn detect_shell() -> Result<ShellKind> {
    let shell_env = env::var("SHELL").ok();
    detect_shell_from_env(shell_env.as_deref())
}

fn detect_shell_from_env(shell_env: Option<&str>) -> Result<ShellKind> {
    if let Some(raw) = shell_env.map(str::trim).filter(|s| !s.is_empty()) {
        let base = raw.split(['/', '\\']).next_back().unwrap_or(raw);
        let stripped = base.trim_start_matches('-');
        let lower = stripped.to_ascii_lowercase();
        let name = lower.strip_suffix(".exe").unwrap_or(&lower);
        return match name {
            "tcsh" => Ok(ShellKind::Tcsh),
            "csh" => Ok(ShellKind::Csh),
            "zsh" => Ok(ShellKind::Zsh),
            "fish" => Ok(ShellKind::Fish),
            "bash" => Ok(ShellKind::Bash),
            "sh" | "dash" | "ash" | "ksh" | "mksh" => Ok(ShellKind::Sh),
            "pwsh" | "powershell" => Ok(ShellKind::Powershell),
            _ => bail!(
                "Unsupported shell '{raw}' detected from $SHELL. Pass --shell <powershell|zsh|bash|fish|tcsh|csh|sh> and/or --profile <path>."
            ),
        };
    }
    if cfg!(windows) {
        return Ok(ShellKind::Powershell);
    }
    if cfg!(target_os = "macos") {
        return Ok(ShellKind::Zsh);
    }
    Ok(ShellKind::Bash)
}

pub fn validate_alias_name(name: &str) -> Result<String> {
    let trimmed = name.trim();
    let mut chars = trimmed.chars();
    let Some(first) = chars.next() else {
        bail!("Alias name cannot be empty.");
    };
    if !(first.is_ascii_alphabetic() || first == '_') {
        bail!("Invalid alias name '{trimmed}': must start with an ASCII letter or '_'.");
    }
    if !chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
        bail!(
            "Invalid alias name '{trimmed}': only ASCII letters, digits, '_', and '-' are allowed."
        );
    }
    if RESERVED_NAMES
        .iter()
        .any(|reserved| reserved.eq_ignore_ascii_case(trimmed))
    {
        bail!("Alias name '{trimmed}' is reserved. Choose a different alias name.");
    }
    Ok(trimmed.to_string())
}

pub fn validate_alias_name_for_shell(name: &str, shell: ShellKind) -> Result<String> {
    let valid = validate_alias_name(name)?;
    if shell == ShellKind::Sh && valid.contains('-') {
        bail!(
            "Invalid alias name '{valid}' for POSIX sh: '-' is not allowed in sh function names."
        );
    }
    Ok(valid)
}

pub fn render_init_script(shell: ShellKind, name: &str, force: bool) -> String {
    match shell {
        ShellKind::Powershell => {
            if force {
                format!(
                    "Remove-Item -Path Alias:{name} -ErrorAction SilentlyContinue\nfunction global:{name} {{ {TARGET_BIN} @args }}\n"
                )
            } else {
                format!(
                    "if (-not (Get-Command '{name}' -CommandType Alias,Function,Application,Cmdlet,ExternalScript -ErrorAction SilentlyContinue)) {{\n    function global:{name} {{ {TARGET_BIN} @args }}\n}}\n"
                )
            }
        }
        ShellKind::Zsh | ShellKind::Bash | ShellKind::Sh => {
            if force {
                format!("unalias {name} 2>/dev/null || true\n{name}() {{ {TARGET_BIN} \"$@\"; }}\n")
            } else {
                format!(
                    "if ! command -v {name} >/dev/null 2>&1; then\n  {name}() {{ {TARGET_BIN} \"$@\"; }}\nfi\n"
                )
            }
        }
        ShellKind::Tcsh | ShellKind::Csh => {
            if force {
                format!("unalias {name} >& /dev/null\nalias {name} '{TARGET_BIN} \\!*'\n")
            } else {
                format!(
                    "which {name} >& /dev/null\nif ( $status != 0 ) alias {name} '{TARGET_BIN} \\!*'\n"
                )
            }
        }
        ShellKind::Fish => {
            if force {
                format!(
                    "function {name} --wraps {TARGET_BIN} --description 'BiteFoundry Obsidian'\n    {TARGET_BIN} $argv\nend\n"
                )
            } else {
                format!(
                    "if not type -q {name}\n    function {name} --wraps {TARGET_BIN} --description 'BiteFoundry Obsidian'\n        {TARGET_BIN} $argv\n    end\nend\n"
                )
            }
        }
    }
}

pub fn render_managed_block(shell: ShellKind, name: &str, force: bool) -> String {
    let body = render_init_script(shell, name, force);
    format!("{BLOCK_START}\n{body}{BLOCK_END}")
}
