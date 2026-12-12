use crate::{env, fs_safe};
use anyhow::{Context, Result, bail};
use ignore::gitignore::GitignoreBuilder;
use std::{fs, io::Write, path::Path};

const ENV_LOCAL_FILE: &str = ".env.local";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GitignoreStatus {
    Ignored,
    NotIgnored,
    NoGitignore,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EnvLocalSummary {
    pub exists: bool,
    pub key_count: usize,
    pub gitignore: GitignoreStatus,
}

/// Check whether workspace-root `.env.local` is matched by `.gitignore` rules inside `root`
/// without ever modifying `.gitignore`.
pub fn env_local_gitignore_status(root: &Path) -> GitignoreStatus {
    let gitignore_path = root.join(".gitignore");
    let has_root_gitignore = fs::symlink_metadata(&gitignore_path)
        .is_ok_and(|meta| meta.is_file() && !meta.file_type().is_symlink());
    if !has_root_gitignore {
        return GitignoreStatus::NoGitignore;
    }
    let mut builder = GitignoreBuilder::new(root);
    let _ = builder.add(&gitignore_path);
    match builder.build() {
        Ok(gi) => {
            if gi.matched(root.join(ENV_LOCAL_FILE), false).is_ignore() {
                GitignoreStatus::Ignored
            } else {
                GitignoreStatus::NotIgnored
            }
        }
        Err(_) => GitignoreStatus::NotIgnored,
    }
}

/// Inspect `.env.local` existence, valid key count, and `.gitignore` status.
pub fn summarize_env_local(root: &Path) -> Result<EnvLocalSummary> {
    let gitignore = env_local_gitignore_status(root);
    let Some(path) = fs_safe::resolve_regular_no_symlinks(root, Path::new(ENV_LOCAL_FILE))? else {
        return Ok(EnvLocalSummary {
            exists: false,
            key_count: 0,
            gitignore,
        });
    };
    let source = fs_safe::read_utf8_bounded(
        &path,
        fs_safe::MAX_TEXT_FILE_BYTES,
        ENV_LOCAL_FILE,
        "8 MiB environment file limit",
    )?;
    let key_count = env::parse_env(&source).map(|vals| vals.len()).unwrap_or(0);
    Ok(EnvLocalSummary {
        exists: true,
        key_count,
        gitignore,
    })
}

/// Atomically insert or update `name=value` inside workspace-root `.env.local`, preserving
/// existing UTF-8 BOMs, line endings, comments, and unrelated entries.
///
/// Newly created `.env.local` files are restricted to `0600` on Unix. Returns `Ok(true)` when
/// `.env.local` was newly created, `Ok(false)` when an existing file was updated.
pub fn upsert_env_local_secret(root: &Path, name: &str, value: &str) -> Result<bool> {
    let name = name.trim();
    if !env::is_valid_name(name) {
        bail!("Invalid variable name: use letters, digits, '_', '.', or '-'");
    }
    if value.contains(['\0', '\r', '\n']) {
        bail!("Secret value cannot contain NUL or newline characters");
    }
    fs_safe::check_root_safe(root)?;

    let existing_path = fs_safe::resolve_regular_no_symlinks(root, Path::new(ENV_LOCAL_FILE))?;
    let formatted_value = format_env_value(value);
    let new_line = format!("{name}={formatted_value}");

    if let Some(path) = existing_path {
        let source = fs_safe::read_utf8_bounded(
            &path,
            fs_safe::MAX_TEXT_FILE_BYTES,
            ENV_LOCAL_FILE,
            "8 MiB environment file limit",
        )?;
        // Validate the whole file first so we never silently corrupt malformed `.env.local` files.
        let _ = env::parse_env(&source).context("Invalid .env.local")?;
        let updated = upsert_line_preserving_format(&source, name, &new_line);
        if updated.len() as u64 > fs_safe::MAX_TEXT_FILE_BYTES {
            bail!(".env.local exceeds the 8 MiB environment file limit");
        }
        fs_safe::write_atomic(&path, updated.as_bytes(), true)?;
        Ok(false)
    } else {
        let target = root.join(ENV_LOCAL_FILE);
        let content = format!("{new_line}\n");
        write_new_secret_file(&target, content.as_bytes())?;
        Ok(true)
    }
}

fn format_env_value(value: &str) -> String {
    let needs_quotes = value.starts_with(char::is_whitespace)
        || value.ends_with(char::is_whitespace)
        || value.starts_with('"')
        || value.starts_with('\'');
    if !needs_quotes {
        return value.to_owned();
    }
    if !value.contains('"') {
        format!("\"{value}\"")
    } else if !value.contains('\'') {
        format!("'{value}'")
    } else {
        value.to_owned()
    }
}

fn upsert_line_preserving_format(source: &str, name: &str, new_line: &str) -> String {
    let (bom_len, body) = crate::split_utf8_bom(source);
    let bom = &source[..bom_len];
    let eol = detect_predominant_eol(body);

    let mut out = String::with_capacity(source.len() + new_line.len() + 4);
    out.push_str(bom);

    let mut last_match_range: Option<std::ops::Range<usize>> = None;
    let mut offset = 0usize;
    for raw_line in body.split_inclusive('\n') {
        let line_len = raw_line.len();
        let line_no_nl = raw_line
            .strip_suffix("\r\n")
            .or_else(|| raw_line.strip_suffix('\n'))
            .unwrap_or(raw_line);
        if line_assigns_name(line_no_nl, name) {
            last_match_range = Some(offset..(offset + line_no_nl.len()));
        }
        offset += line_len;
    }

    if let Some(range) = last_match_range {
        out.push_str(&body[..range.start]);
        out.push_str(new_line);
        out.push_str(&body[range.end..]);
        return out;
    }

    out.push_str(body);
    if !body.is_empty() && !body.ends_with('\n') {
        out.push_str(eol);
    }
    out.push_str(new_line);
    out.push_str(eol);
    out
}

fn line_assigns_name(line: &str, target: &str) -> bool {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with("//") {
        return false;
    }
    let trimmed = trimmed
        .strip_prefix("export")
        .filter(|rest| rest.starts_with(char::is_whitespace))
        .map(str::trim_start)
        .unwrap_or(trimmed);
    trimmed
        .split_once('=')
        .is_some_and(|(lhs, _)| lhs.trim() == target)
}

fn detect_predominant_eol(body: &str) -> &'static str {
    let crlf = body.matches("\r\n").count();
    let lf = body.matches('\n').count().saturating_sub(crlf);
    if crlf > lf { "\r\n" } else { "\n" }
}

fn write_new_secret_file(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    let mut temp =
        tempfile::NamedTempFile::new_in(parent).context("Could not create temporary file")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        temp.as_file()
            .set_permissions(fs::Permissions::from_mode(0o600))
            .context("Could not set 0600 permissions on .env.local")?;
    }
    temp.write_all(bytes)
        .context("Could not write .env.local")?;
    temp.as_file()
        .sync_all()
        .context("Could not sync .env.local")?;
    temp.persist(path)
        .map_err(|error| error.error)
        .context("Could not create .env.local")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creates_updates_and_preserves_bom_crlf_and_comments() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();

        // Create fresh .env.local
        let created = upsert_env_local_secret(root, "apiKey", "sk_live_123").unwrap();
        assert!(created);
        let raw = fs::read_to_string(root.join(".env.local")).unwrap();
        assert_eq!(raw, "apiKey=sk_live_123\n");

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(root.join(".env.local"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }

        // Preserve BOM, CRLF, comments, and other keys on update & append
        let seeded = "\u{feff}# Local secrets\r\nother=keep\r\napiKey=old_val\r\n";
        fs::write(root.join(".env.local"), seeded).unwrap();
        let created_again = upsert_env_local_secret(root, "apiKey", "new_val").unwrap();
        assert!(!created_again);
        upsert_env_local_secret(root, "accessToken", "tok_abc").unwrap();

        let after = fs::read_to_string(root.join(".env.local")).unwrap();
        assert_eq!(
            after,
            "\u{feff}# Local secrets\r\nother=keep\r\napiKey=new_val\r\naccessToken=tok_abc\r\n"
        );
        let parsed = env::parse_env(&after).unwrap();
        assert_eq!(parsed["other"], "keep");
        assert_eq!(parsed["apiKey"], "new_val");
        assert_eq!(parsed["accessToken"], "tok_abc");
    }

    #[test]
    fn detects_gitignore_status_and_rejects_symlinks_and_bad_names() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        assert_eq!(
            env_local_gitignore_status(root),
            GitignoreStatus::NoGitignore
        );

        fs::write(root.join(".gitignore"), "dist/\n").unwrap();
        assert_eq!(
            env_local_gitignore_status(root),
            GitignoreStatus::NotIgnored
        );

        fs::write(root.join(".gitignore"), "dist/\n.env.local\n").unwrap();
        assert_eq!(env_local_gitignore_status(root), GitignoreStatus::Ignored);

        assert!(upsert_env_local_secret(root, "123bad", "x").is_err());
        assert!(upsert_env_local_secret(root, "okKey", "line1\nline2").is_err());

        #[cfg(unix)]
        {
            let outside = tempfile::tempdir().unwrap();
            let target = outside.path().join("leak.env");
            fs::write(&target, "a=b\n").unwrap();
            std::os::unix::fs::symlink(&target, root.join(".env.local")).unwrap();
            assert!(upsert_env_local_secret(root, "okKey", "val").is_err());
        }
    }
}
