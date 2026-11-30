use std::{fs, path::Path};

use super::{
    profile::{default_bash_profile_paths, default_tcsh_profile_paths, reload_instruction},
    *,
};

#[test]
fn validates_alias_names_and_rejects_reserved_or_invalid() {
    assert_eq!(validate_alias_name("ob").unwrap(), "ob");
    assert_eq!(validate_alias_name("obs").unwrap(), "obs");
    assert_eq!(validate_alias_name("my_obs-1").unwrap(), "my_obs-1");
    assert!(validate_alias_name("").is_err());
    assert!(validate_alias_name("1bad").is_err());
    assert!(validate_alias_name("ob;rm").is_err());
    assert!(validate_alias_name("bitefoundry-obsidian").is_err());
    assert!(validate_alias_name("if").is_err());
}

#[test]
fn renders_scripts_for_all_shells() {
    let ps = render_init_script(ShellKind::Powershell, "ob", false);
    assert!(ps.contains("function global:ob { bitefoundry-obsidian @args }"));
    assert!(ps.contains("Get-Command 'ob'"));

    let ps_force = render_init_script(ShellKind::Powershell, "ob", true);
    assert!(!ps_force.contains("Get-Command"));
    assert!(ps_force.contains("Remove-Item -Path Alias:ob -ErrorAction SilentlyContinue"));
    assert!(ps_force.contains("function global:ob { bitefoundry-obsidian @args }"));

    let zsh = render_init_script(ShellKind::Zsh, "ob", false);
    assert!(zsh.contains("ob() { bitefoundry-obsidian \"$@\"; }"));
    assert!(zsh.contains("command -v ob"));

    let fish = render_init_script(ShellKind::Fish, "ob", false);
    assert!(fish.contains("function ob --wraps bitefoundry-obsidian"));
    assert!(fish.contains("not type -q ob"));
}

#[test]
fn powershell_force_script_removes_existing_alias_before_function() {
    let script = render_init_script(ShellKind::Powershell, "ob", true);
    let removal = "Remove-Item -Path Alias:ob -ErrorAction SilentlyContinue";
    let removal_at = script.find(removal).unwrap();
    let function_at = script.find("function global:ob {").unwrap();
    assert!(removal_at < function_at);
}

#[test]
fn powershell_guard_checks_existing_functions() {
    let script = render_init_script(ShellKind::Powershell, "ob", false);
    let guard = script
        .lines()
        .find(|line| line.contains("Get-Command 'ob'"))
        .unwrap();
    let kinds = guard
        .split("-CommandType ")
        .nth(1)
        .and_then(|rest| rest.split_whitespace().next())
        .unwrap();
    assert!(kinds.split(',').any(|kind| kind == "Function"));
}

#[test]
fn upsert_and_remove_managed_block_are_idempotent() {
    let block = render_managed_block(ShellKind::Zsh, "ob", false);
    let initial = "export EDITOR=nvim\n";

    let (once, changed1) = upsert_managed_block(initial, &block);
    assert!(changed1);
    assert!(once.starts_with("export EDITOR=nvim\n\n# >>> bitefoundry obsidian alias >>>"));
    assert!(extract_managed_block(&once).is_some());

    let (twice, changed2) = upsert_managed_block(&once, &block);
    assert!(!changed2);
    assert_eq!(once, twice);

    let updated_block = render_managed_block(ShellKind::Zsh, "obs", true);
    let (replaced, changed3) = upsert_managed_block(&once, &updated_block);
    assert!(changed3);
    assert!(replaced.contains("obs() { bitefoundry-obsidian \"$@\"; }"));
    assert!(!replaced.contains("ob() { bitefoundry-obsidian \"$@\"; }"));

    let (removed, was_removed) = remove_managed_block(&replaced);
    assert!(was_removed);
    assert_eq!(removed, "export EDITOR=nvim\n");

    let (removed_again, was_removed_again) = remove_managed_block(&removed);
    assert!(!was_removed_again);
    assert_eq!(removed_again, "export EDITOR=nvim\n");
}

#[test]
fn install_status_uninstall_roundtrip_on_temp_profile() {
    let tmp = tempfile::tempdir().unwrap();
    let profile = tmp.path().join("profile.ps1");
    fs::write(&profile, "# existing profile\n").unwrap();

    cmd_alias(
        AliasCommand::Install {
            shell: Some(ShellKind::Powershell),
            profile: Some(profile.clone()),
            name: "ob".into(),
            force: false,
            dry_run: true,
        },
        false,
    )
    .unwrap();
    assert_eq!(
        fs::read_to_string(&profile).unwrap(),
        "# existing profile\n"
    );

    cmd_alias(
        AliasCommand::Install {
            shell: Some(ShellKind::Powershell),
            profile: Some(profile.clone()),
            name: "ob".into(),
            force: false,
            dry_run: false,
        },
        false,
    )
    .unwrap();
    let installed = fs::read_to_string(&profile).unwrap();
    assert!(installed.contains("function global:ob { bitefoundry-obsidian @args }"));

    cmd_alias(
        AliasCommand::Status {
            shell: Some(ShellKind::Powershell),
            profile: Some(profile.clone()),
            name: "ob".into(),
        },
        false,
    )
    .unwrap();

    cmd_alias(
        AliasCommand::Uninstall {
            shell: Some(ShellKind::Powershell),
            profile: Some(profile.clone()),
            dry_run: false,
        },
        false,
    )
    .unwrap();
    assert_eq!(
        fs::read_to_string(&profile).unwrap(),
        "# existing profile\n"
    );
}

#[test]
fn detect_shell_handles_all_supported_shells_login_prefix_and_rejects_unknown() {
    assert_eq!(
        detect_shell_from_env(Some("/bin/tcsh")).unwrap(),
        ShellKind::Tcsh
    );
    assert_eq!(
        detect_shell_from_env(Some("-tcsh")).unwrap(),
        ShellKind::Tcsh
    );
    assert_eq!(
        detect_shell_from_env(Some("/home/bashir/bin/tcsh")).unwrap(),
        ShellKind::Tcsh
    );
    assert_eq!(
        detect_shell_from_env(Some("/bin/csh")).unwrap(),
        ShellKind::Csh
    );
    assert_eq!(
        detect_shell_from_env(Some("/bin/sh")).unwrap(),
        ShellKind::Sh
    );
    assert_eq!(
        detect_shell_from_env(Some("/usr/bin/dash")).unwrap(),
        ShellKind::Sh
    );
    assert_eq!(
        detect_shell_from_env(Some("/bin/ash")).unwrap(),
        ShellKind::Sh
    );
    assert_eq!(
        detect_shell_from_env(Some("/bin/ksh")).unwrap(),
        ShellKind::Sh
    );
    assert_eq!(
        detect_shell_from_env(Some("/bin/mksh")).unwrap(),
        ShellKind::Sh
    );
    assert_eq!(detect_shell_from_env(Some("-zsh")).unwrap(), ShellKind::Zsh);
    assert_eq!(
        detect_shell_from_env(Some("/usr/bin/fish")).unwrap(),
        ShellKind::Fish
    );
    assert_eq!(
        detect_shell_from_env(Some("/bin/bash")).unwrap(),
        ShellKind::Bash
    );
    assert_eq!(
        detect_shell_from_env(Some(r"C:\Program Files\PowerShell\7\pwsh.exe")).unwrap(),
        ShellKind::Powershell
    );

    for unknown in ["/usr/bin/nu", "xonsh", "/opt/elvish"] {
        let err = detect_shell_from_env(Some(unknown)).unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("Unsupported shell") && msg.contains("--shell"),
            "expected clear unsupported shell error for {unknown}, got: {msg}"
        );
    }

    // Unset or empty falls back to platform default.
    let fallback = detect_shell_from_env(None).unwrap();
    let empty_fallback = detect_shell_from_env(Some("   ")).unwrap();
    assert_eq!(fallback, empty_fallback);
}

#[test]
fn renders_tcsh_csh_sh_scripts_and_reload_instructions() {
    let tcsh = render_init_script(ShellKind::Tcsh, "ob", false);
    assert_eq!(
        tcsh,
        "which ob >& /dev/null\nif ( $status != 0 ) alias ob 'bitefoundry-obsidian \\!*'\n"
    );
    let tcsh_force = render_init_script(ShellKind::Tcsh, "ob", true);
    assert_eq!(
        tcsh_force,
        "unalias ob >& /dev/null\nalias ob 'bitefoundry-obsidian \\!*'\n"
    );
    assert_eq!(render_init_script(ShellKind::Csh, "ob", false), tcsh);
    assert_eq!(render_init_script(ShellKind::Csh, "ob", true), tcsh_force);

    let sh = render_init_script(ShellKind::Sh, "ob", false);
    assert_eq!(sh, render_init_script(ShellKind::Bash, "ob", false));
    assert!(validate_alias_name_for_shell("my-ob", ShellKind::Sh).is_err());
    assert!(validate_alias_name_for_shell("my_ob", ShellKind::Sh).is_ok());
    assert!(validate_alias_name_for_shell("my-ob", ShellKind::Bash).is_ok());

    let p = Path::new("/tmp/.profile");
    assert_eq!(reload_instruction(ShellKind::Sh, p), ". \"/tmp/.profile\"");
    assert_eq!(
        reload_instruction(ShellKind::Powershell, p),
        ". \"/tmp/.profile\""
    );
    assert_eq!(
        reload_instruction(ShellKind::Tcsh, p),
        "source \"/tmp/.profile\""
    );
    assert_eq!(
        reload_instruction(ShellKind::Csh, p),
        "source \"/tmp/.profile\""
    );
}

#[test]
fn tcsh_preserves_existing_cshrc_and_bash_uses_bash_profile_when_bashrc_absent() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();

    // Neither .tcshrc nor .cshrc exists -> defaults to .tcshrc.
    assert_eq!(default_tcsh_profile_paths(home), vec![home.join(".tcshrc")]);

    // Only .cshrc exists -> MUST pick .cshrc so tcsh doesn't ignore it.
    fs::write(home.join(".cshrc"), "# existing cshrc\n").unwrap();
    assert_eq!(default_tcsh_profile_paths(home), vec![home.join(".cshrc")]);

    // Once .tcshrc exists too -> picks .tcshrc.
    fs::write(home.join(".tcshrc"), "# existing tcshrc\n").unwrap();
    assert_eq!(default_tcsh_profile_paths(home), vec![home.join(".tcshrc")]);

    // Bash: .bash_profile without .bashrc -> picks .bash_profile (both macOS and Linux).
    assert_eq!(default_bash_profile_paths(home), vec![home.join(".bashrc")]);
    fs::write(home.join(".bash_profile"), "# existing bash_profile\n").unwrap();
    assert_eq!(
        default_bash_profile_paths(home),
        vec![home.join(".bash_profile")]
    );
    fs::write(home.join(".bashrc"), "# existing bashrc\n").unwrap();
    assert_eq!(default_bash_profile_paths(home), vec![home.join(".bashrc")]);
}

#[cfg(unix)]
#[test]
fn symlinked_and_dangling_rc_files_preserve_symlinks() {
    use std::os::unix::fs::symlink;

    let tmp = tempfile::tempdir().unwrap();
    let dotfiles = tmp.path().join("dotfiles");
    fs::create_dir_all(&dotfiles).unwrap();

    // 1. Valid symlink: install and uninstall must preserve the symlink and mutate target.
    let real_rc = dotfiles.join("tcshrc");
    fs::write(&real_rc, "set prompt = '% '\n").unwrap();
    let linked_rc = tmp.path().join(".tcshrc");
    symlink(&real_rc, &linked_rc).unwrap();

    cmd_alias(
        AliasCommand::Install {
            shell: Some(ShellKind::Tcsh),
            profile: Some(linked_rc.clone()),
            name: "ob".into(),
            force: false,
            dry_run: false,
        },
        false,
    )
    .unwrap();
    assert!(linked_rc
        .symlink_metadata()
        .unwrap()
        .file_type()
        .is_symlink());
    let after_install = fs::read_to_string(&real_rc).unwrap();
    assert!(after_install.contains("alias ob 'bitefoundry-obsidian \\!*'"));

    cmd_alias(
        AliasCommand::Uninstall {
            shell: Some(ShellKind::Tcsh),
            profile: Some(linked_rc.clone()),
            dry_run: false,
        },
        false,
    )
    .unwrap();
    assert!(linked_rc
        .symlink_metadata()
        .unwrap()
        .file_type()
        .is_symlink());
    assert_eq!(fs::read_to_string(&real_rc).unwrap(), "set prompt = '% '\n");

    // 2. Dangling relative symlink with missing target parent dir: creates parent dir and target.
    let dangling_link = tmp.path().join(".cshrc");
    symlink("nested/dir/cshrc", &dangling_link).unwrap();
    assert!(dangling_link.symlink_metadata().is_ok());
    assert!(!dangling_link.exists());

    cmd_alias(
        AliasCommand::Install {
            shell: Some(ShellKind::Csh),
            profile: Some(dangling_link.clone()),
            name: "ob".into(),
            force: true,
            dry_run: false,
        },
        false,
    )
    .unwrap();
    assert!(dangling_link
        .symlink_metadata()
        .unwrap()
        .file_type()
        .is_symlink());
    assert!(dangling_link.exists());
    let target_file = tmp.path().join("nested/dir/cshrc");
    assert!(fs::read_to_string(&target_file)
        .unwrap()
        .contains("unalias ob >& /dev/null"));
}
