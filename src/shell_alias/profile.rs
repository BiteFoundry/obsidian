use std::{
    env, fs,
    path::{Path, PathBuf},
};

use anyhow::{bail, Context, Result};

use super::{ShellKind, BLOCK_END, BLOCK_START};

pub fn default_profile_paths(shell: ShellKind) -> Result<Vec<PathBuf>> {
    match shell {
        ShellKind::Powershell => {
            if let Some(p) = env::var_os("PROFILE").filter(|v| !v.is_empty()) {
                return Ok(vec![PathBuf::from(p)]);
            }
            let docs = match dirs::document_dir() {
                Some(d) => d,
                None => dirs::home_dir()
                    .context("Could not determine home directory")?
                    .join("Documents"),
            };
            let ps7 = docs
                .join("PowerShell")
                .join("Microsoft.PowerShell_profile.ps1");
            if cfg!(windows) {
                let ps5 = docs
                    .join("WindowsPowerShell")
                    .join("Microsoft.PowerShell_profile.ps1");
                let mut paths = Vec::new();
                if ps7.exists() || ps7.parent().is_some_and(|p| p.exists()) {
                    paths.push(ps7.clone());
                }
                if ps5.exists() || ps5.parent().is_some_and(|p| p.exists()) {
                    paths.push(ps5);
                }
                if paths.is_empty() {
                    paths.push(ps7);
                }
                Ok(paths)
            } else {
                Ok(vec![ps7])
            }
        }
        ShellKind::Zsh => {
            if let Some(zdot) = env::var_os("ZDOTDIR").filter(|v| !v.is_empty()) {
                return Ok(vec![PathBuf::from(zdot).join(".zshrc")]);
            }
            let home = dirs::home_dir().context("Could not determine home directory")?;
            Ok(vec![home.join(".zshrc")])
        }
        ShellKind::Bash => {
            let home = dirs::home_dir().context("Could not determine home directory")?;
            Ok(default_bash_profile_paths(&home))
        }
        ShellKind::Tcsh => {
            let home = dirs::home_dir().context("Could not determine home directory")?;
            Ok(default_tcsh_profile_paths(&home))
        }
        ShellKind::Csh => {
            let home = dirs::home_dir().context("Could not determine home directory")?;
            Ok(vec![home.join(".cshrc")])
        }
        ShellKind::Sh => {
            let sh_env = env::var_os("ENV").filter(|v| !v.is_empty());
            if let Some(env_val) = sh_env {
                return Ok(vec![PathBuf::from(env_val)]);
            }
            let home = dirs::home_dir().context("Could not determine home directory")?;
            Ok(vec![home.join(".profile")])
        }
        ShellKind::Fish => {
            if let Some(xdg) = env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
                return Ok(vec![PathBuf::from(xdg).join("fish").join("config.fish")]);
            }
            let home = dirs::home_dir().context("Could not determine home directory")?;
            Ok(vec![home.join(".config").join("fish").join("config.fish")])
        }
    }
}

pub(super) fn default_tcsh_profile_paths(home: &Path) -> Vec<PathBuf> {
    let tcshrc = home.join(".tcshrc");
    if tcshrc.exists() {
        return vec![tcshrc];
    }
    let cshrc = home.join(".cshrc");
    if cshrc.exists() {
        return vec![cshrc];
    }
    vec![tcshrc]
}

pub(super) fn default_bash_profile_paths(home: &Path) -> Vec<PathBuf> {
    let bashrc = home.join(".bashrc");
    let bash_profile = home.join(".bash_profile");
    if !bashrc.exists() && bash_profile.exists() {
        return vec![bash_profile];
    }
    vec![bashrc]
}

pub fn find_path_collision(name: &str) -> Option<PathBuf> {
    let path_var = env::var_os("PATH")?;
    let pathext: Vec<String> = if cfg!(windows) {
        env::var("PATHEXT")
            .unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD;.PS1".to_string())
            .split(';')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_ascii_lowercase())
            .collect()
    } else {
        Vec::new()
    };

    for dir in env::split_paths(&path_var) {
        if dir.as_os_str().is_empty() {
            continue;
        }
        if cfg!(windows) {
            let direct = dir.join(name);
            if direct.is_file() {
                return Some(direct);
            }
            for ext in &pathext {
                let candidate = dir.join(format!("{name}{ext}"));
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        } else {
            let candidate = dir.join(name);
            if candidate.is_file() && is_executable_unix(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

#[cfg(unix)]
fn is_executable_unix(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path)
        .map(|m| m.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

#[cfg(not(unix))]
fn is_executable_unix(_path: &Path) -> bool {
    true
}

pub fn extract_managed_block(content: &str) -> Option<String> {
    let normalized = content.replace("\r\n", "\n");
    let start = normalized.find(BLOCK_START)?;
    let rest = &normalized[start..];
    let end_rel = rest.find(BLOCK_END)?;
    let end = start + end_rel + BLOCK_END.len();
    Some(normalized[start..end].to_string())
}

pub fn upsert_managed_block(existing: &str, block: &str) -> (String, bool) {
    let use_crlf = existing.contains("\r\n");
    let normalized = existing.replace("\r\n", "\n");
    let block_norm = block.replace("\r\n", "\n");

    let updated_norm = if let Some(start) = normalized.find(BLOCK_START) {
        let rest = &normalized[start..];
        if let Some(end_rel) = rest.find(BLOCK_END) {
            let end = start + end_rel + BLOCK_END.len();
            let mut out = String::with_capacity(normalized.len() + block_norm.len());
            out.push_str(&normalized[..start]);
            out.push_str(&block_norm);
            out.push_str(&normalized[end..]);
            if !out.ends_with('\n') {
                out.push('\n');
            }
            out
        } else {
            let trimmed = normalized.trim_end_matches('\n');
            format!("{trimmed}\n\n{block_norm}\n")
        }
    } else if normalized.trim().is_empty() {
        format!("{block_norm}\n")
    } else {
        let trimmed = normalized.trim_end_matches('\n');
        format!("{trimmed}\n\n{block_norm}\n")
    };

    let changed = updated_norm != normalized;
    let final_text = if use_crlf {
        updated_norm.replace('\n', "\r\n")
    } else {
        updated_norm
    };
    (final_text, changed)
}

pub fn remove_managed_block(existing: &str) -> (String, bool) {
    let use_crlf = existing.contains("\r\n");
    let normalized = existing.replace("\r\n", "\n");

    let Some(start) = normalized.find(BLOCK_START) else {
        return (existing.to_string(), false);
    };
    let rest = &normalized[start..];
    let Some(end_rel) = rest.find(BLOCK_END) else {
        return (existing.to_string(), false);
    };
    let mut end = start + end_rel + BLOCK_END.len();
    if normalized[end..].starts_with('\n') {
        end += 1;
    }

    let before = normalized[..start].trim_end_matches('\n');
    let after = normalized[end..].trim_start_matches('\n');

    let updated_norm = match (before.is_empty(), after.is_empty()) {
        (true, true) => String::new(),
        (true, false) => {
            if after.ends_with('\n') {
                after.to_string()
            } else {
                format!("{after}\n")
            }
        }
        (false, true) => format!("{before}\n"),
        (false, false) => {
            if after.ends_with('\n') {
                format!("{before}\n\n{after}")
            } else {
                format!("{before}\n\n{after}\n")
            }
        }
    };

    let final_text = if use_crlf {
        updated_norm.replace('\n', "\r\n")
    } else {
        updated_norm
    };
    (final_text, true)
}

pub(super) fn resolve_profile_write_target(profile_path: &Path) -> Result<PathBuf> {
    let mut current = profile_path.to_path_buf();
    for _ in 0..40 {
        let Ok(meta) = fs::symlink_metadata(&current) else {
            return Ok(current);
        };
        if !meta.file_type().is_symlink() {
            if meta.file_type().is_dir() {
                bail!(
                    "Shell profile path {} resolves to a directory, not a file.",
                    profile_path.display()
                );
            }
            return Ok(current);
        }
        let raw_target = fs::read_link(&current).with_context(|| {
            format!(
                "Failed to read symlink target for shell profile {}",
                current.display()
            )
        })?;
        current = if raw_target.is_absolute() {
            raw_target
        } else {
            current
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or_else(|| Path::new("."))
                .join(raw_target)
        };
    }
    bail!(
        "Shell profile symlink loop detected at {}",
        profile_path.display()
    )
}

pub(super) fn reload_instruction(shell: ShellKind, profile_path: &Path) -> String {
    match shell {
        ShellKind::Powershell | ShellKind::Sh => format!(". \"{}\"", profile_path.display()),
        ShellKind::Zsh | ShellKind::Bash | ShellKind::Fish | ShellKind::Tcsh | ShellKind::Csh => {
            format!("source \"{}\"", profile_path.display())
        }
    }
}
