use std::{fs, path::PathBuf};

use anyhow::{Context, Result};
use serde_json::json;

use super::{
    default_profile_paths, detect_shell, extract_managed_block, find_path_collision,
    profile::{reload_instruction, resolve_profile_write_target},
    remove_managed_block, render_init_script, render_managed_block, upsert_managed_block,
    validate_alias_name_for_shell, AliasCommand, ShellKind, TARGET_BIN,
};

pub fn cmd_alias(action: AliasCommand, json_out: bool) -> Result<()> {
    match action {
        AliasCommand::Snippet { shell, name, force } => cmd_snippet(shell, &name, force, json_out),
        AliasCommand::Install {
            shell,
            profile,
            name,
            force,
            dry_run,
        } => cmd_install(shell, profile, &name, force, dry_run, json_out),
        AliasCommand::Uninstall {
            shell,
            profile,
            dry_run,
        } => cmd_uninstall(shell, profile, dry_run, json_out),
        AliasCommand::Status {
            shell,
            profile,
            name,
        } => cmd_status(shell, profile, &name, json_out),
    }
}

fn cmd_snippet(shell: Option<ShellKind>, name: &str, force: bool, json_out: bool) -> Result<()> {
    let shell = match shell {
        Some(s) => s,
        None => detect_shell()?,
    };
    let alias_name = validate_alias_name_for_shell(name, shell)?;
    let script = render_init_script(shell, &alias_name, force);
    if json_out {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "ok": true,
                "action": "snippet",
                "shell": shell.as_str(),
                "alias": alias_name,
                "target": TARGET_BIN,
                "force": force,
                "script": script,
            }))?
        );
    } else {
        print!("{script}");
    }
    Ok(())
}

fn cmd_install(
    shell: Option<ShellKind>,
    profile: Option<PathBuf>,
    name: &str,
    force: bool,
    dry_run: bool,
    json_out: bool,
) -> Result<()> {
    let shell = match shell {
        Some(s) => s,
        None => detect_shell()?,
    };
    let alias_name = validate_alias_name_for_shell(name, shell)?;
    let profile_paths = match profile {
        Some(p) => vec![p],
        None => default_profile_paths(shell)?,
    };

    let collision = find_path_collision(&alias_name);
    let block = render_managed_block(shell, &alias_name, force);

    let mut any_changed = false;
    let mut results = Vec::with_capacity(profile_paths.len());
    for profile_path in &profile_paths {
        let write_target = resolve_profile_write_target(profile_path)?;
        let existing = if profile_path.exists() {
            fs::read_to_string(profile_path).with_context(|| {
                format!("Failed to read shell profile {}", profile_path.display())
            })?
        } else {
            String::new()
        };

        let (updated, changed) = upsert_managed_block(&existing, &block);
        if changed {
            any_changed = true;
        }

        if !dry_run && changed {
            if let Some(parent) = write_target.parent() {
                if !parent.as_os_str().is_empty() && !parent.exists() {
                    fs::create_dir_all(parent).with_context(|| {
                        format!(
                            "Failed to create profile directory {} for {}",
                            parent.display(),
                            profile_path.display()
                        )
                    })?;
                }
            }
            fs::write(&write_target, updated).with_context(|| {
                format!(
                    "Failed to write shell profile {} (target {})",
                    profile_path.display(),
                    write_target.display()
                )
            })?;
        }
        results.push((profile_path.clone(), changed));
    }

    let primary_path = &profile_paths[0];
    let reload_hint = reload_instruction(shell, primary_path);
    if json_out {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "ok": true,
                "action": "install",
                "shell": shell.as_str(),
                "profile": primary_path.display().to_string(),
                "profiles": results.iter().map(|(p, ch)| json!({
                    "path": p.display().to_string(),
                    "changed": ch,
                })).collect::<Vec<_>>(),
                "alias": alias_name,
                "target": TARGET_BIN,
                "force": force,
                "dry_run": dry_run,
                "changed": any_changed,
                "collision": collision.as_ref().map(|p| p.display().to_string()),
                "block": block,
                "reload_hint": reload_hint,
            }))?
        );
    } else {
        print_install_summary(
            &results,
            shell,
            &alias_name,
            force,
            dry_run,
            any_changed,
            &block,
            &reload_hint,
            collision.as_deref(),
        );
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn print_install_summary(
    results: &[(PathBuf, bool)],
    shell: ShellKind,
    alias_name: &str,
    force: bool,
    dry_run: bool,
    any_changed: bool,
    block: &str,
    reload_hint: &str,
    collision: Option<&std::path::Path>,
) {
    for (profile_path, changed) in results {
        if dry_run {
            println!(
                "[dry-run] Would {} alias ({alias_name} -> {TARGET_BIN}) in {} ({}).",
                if *changed { "update" } else { "keep existing" },
                profile_path.display(),
                shell.as_str()
            );
        } else if *changed {
            println!(
                "Installed alias ({alias_name} -> {TARGET_BIN}) in {}.",
                profile_path.display()
            );
        } else {
            println!(
                "Alias ({alias_name} -> {TARGET_BIN}) is already up to date in {}.",
                profile_path.display()
            );
        }
    }
    if dry_run {
        println!("\n{block}");
    } else if any_changed {
        println!("Reload your shell or run: {reload_hint}");
    }

    if let Some(path) = collision {
        eprintln!(
            "Warning: '{alias_name}' already exists on PATH ({}). {}",
            path.display(),
            if force {
                "Overriding because --force was passed."
            } else {
                "The guarded alias will skip it; pick another name with --name <NAME> or pass --force."
            }
        );
    }
}

fn cmd_uninstall(
    shell: Option<ShellKind>,
    profile: Option<PathBuf>,
    dry_run: bool,
    json_out: bool,
) -> Result<()> {
    let shell = match shell {
        Some(s) => s,
        None => detect_shell()?,
    };
    let profile_paths = match profile {
        Some(p) => vec![p],
        None => default_profile_paths(shell)?,
    };

    let mut any_removed = false;
    let mut any_existed = false;
    let mut results = Vec::with_capacity(profile_paths.len());
    for profile_path in &profile_paths {
        let (removed, existed) = if profile_path.exists() {
            let write_target = resolve_profile_write_target(profile_path)?;
            let existing = fs::read_to_string(&write_target).with_context(|| {
                format!("Failed to read shell profile {}", profile_path.display())
            })?;
            let (updated, removed) = remove_managed_block(&existing);
            if removed && !dry_run {
                fs::write(&write_target, updated).with_context(|| {
                    format!(
                        "Failed to write shell profile {} (target {})",
                        profile_path.display(),
                        write_target.display()
                    )
                })?;
            }
            (removed, true)
        } else {
            (false, false)
        };
        any_removed |= removed;
        any_existed |= existed;
        results.push((profile_path.clone(), existed, removed));
    }

    let primary_path = &profile_paths[0];
    if json_out {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "ok": true,
                "action": "uninstall",
                "shell": shell.as_str(),
                "profile": primary_path.display().to_string(),
                "profiles": results.iter().map(|(p, ex, rem)| json!({
                    "path": p.display().to_string(),
                    "profile_exists": ex,
                    "removed": rem,
                })).collect::<Vec<_>>(),
                "profile_exists": any_existed,
                "dry_run": dry_run,
                "removed": any_removed,
            }))?
        );
    } else {
        for (profile_path, _, removed) in &results {
            if *removed {
                if dry_run {
                    println!(
                        "[dry-run] Would remove BiteFoundry Obsidian alias block from {}.",
                        profile_path.display()
                    );
                } else {
                    println!(
                        "Removed BiteFoundry Obsidian alias block from {}.",
                        profile_path.display()
                    );
                }
            } else {
                println!(
                    "No BiteFoundry Obsidian alias block found in {}.",
                    profile_path.display()
                );
            }
        }
    }
    Ok(())
}

fn cmd_status(
    shell: Option<ShellKind>,
    profile: Option<PathBuf>,
    name: &str,
    json_out: bool,
) -> Result<()> {
    let shell = match shell {
        Some(s) => s,
        None => detect_shell()?,
    };
    let alias_name = validate_alias_name_for_shell(name, shell)?;
    let profile_paths = match profile {
        Some(p) => vec![p],
        None => default_profile_paths(shell)?,
    };

    let mut entries = Vec::with_capacity(profile_paths.len());
    for profile_path in &profile_paths {
        let exists = profile_path.exists();
        let block = if exists {
            let existing = fs::read_to_string(profile_path).with_context(|| {
                format!("Failed to read shell profile {}", profile_path.display())
            })?;
            extract_managed_block(&existing)
        } else {
            None
        };
        entries.push((profile_path.clone(), exists, block));
    }

    let primary = &entries[0];
    let installed = entries.iter().any(|(_, _, b)| b.is_some());
    let collision = find_path_collision(&alias_name);

    if json_out {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "ok": true,
                "shell": shell.as_str(),
                "profile": primary.0.display().to_string(),
                "profile_exists": primary.1,
                "installed": installed,
                "block": primary.2,
                "profiles": entries.iter().map(|(p, ex, b)| json!({
                    "path": p.display().to_string(),
                    "profile_exists": ex,
                    "installed": b.is_some(),
                })).collect::<Vec<_>>(),
                "checked_alias": alias_name,
                "collision": collision.as_ref().map(|p| p.display().to_string()),
            }))?
        );
    } else {
        println!("Shell:   {}", shell.as_str());
        for (profile_path, _, block) in &entries {
            println!(
                "Profile: {} ({})",
                profile_path.display(),
                if block.is_some() {
                    "installed"
                } else {
                    "not installed"
                }
            );
        }
        if let Some(ref path) = collision {
            println!("PATH collision ({alias_name}): {}", path.display());
        }
        if let Some(b) = entries.iter().find_map(|(_, _, b)| b.as_ref()) {
            println!("\n{b}");
        }
    }
    Ok(())
}
