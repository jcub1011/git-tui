//! The commit identity (`user.name` / `user.email`) at global and local scope, read with the
//! `git` executable so it honors `GIT_CONFIG_GLOBAL`, XDG config, and includes exactly as
//! `git commit` does. Changes go through [`super::ops::set_local_identity`] and
//! [`super::ops::unset_local_identity`].

use std::path::Path;

use anyhow::{Result, bail};

use super::cli::{GitCmd, run};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Identity {
    pub name: Option<String>,
    pub email: Option<String>,
}

impl Identity {
    pub fn is_empty(&self) -> bool {
        self.name.is_none() && self.email.is_none()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IdentityScopes {
    pub global: Identity,
    pub local: Identity,
}

/// Read the identity set at global and local scope for the repo at `repo`.
pub fn identity_scopes(repo: &Path) -> Result<IdentityScopes> {
    let out = run(&GitCmd::new(repo, ["config", "--show-scope", "--get-regexp", r"^user\.(name|email)$"]))?;
    // Exit 1 with no output: none of the keys is set anywhere.
    if !out.success && !out.combined().trim().is_empty() {
        bail!("git config failed: {}", out.combined());
    }
    Ok(parse_identity_scopes(&out.stdout))
}

/// Parse `git config --show-scope --get-regexp` output (`global\tuser.name Ada Lovelace`).
/// Later lines win, as they do for git. Scopes other than global and local are ignored.
pub fn parse_identity_scopes(text: &str) -> IdentityScopes {
    let mut s = IdentityScopes::default();
    for line in text.lines() {
        let Some((scope, rest)) = line.split_once('\t') else { continue };
        let target = match scope {
            "global" => &mut s.global,
            "local" => &mut s.local,
            _ => continue,
        };
        // A key set to nothing still counts as set: git uses it (and fails on it).
        let (key, value) = rest.split_once(' ').unwrap_or((rest, ""));
        let value = Some(value.to_string());
        // Keys are case-insensitive; git prints them lowercased, but be safe.
        match key.to_ascii_lowercase().as_str() {
            "user.name" => target.name = value,
            "user.email" => target.email = value,
            _ => {}
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_scopes() {
        assert_eq!(parse_identity_scopes(""), IdentityScopes::default());

        let s = parse_identity_scopes("global\tuser.name Ada Lovelace\nglobal\tuser.email ada@example.com\n");
        assert_eq!(s.global.name.as_deref(), Some("Ada Lovelace"));
        assert_eq!(s.global.email.as_deref(), Some("ada@example.com"));
        assert!(s.local.is_empty());

        let s = parse_identity_scopes(
            "system\tuser.name Sys\nglobal\tuser.name Ada\nlocal\tuser.email work@corp.com\nlocal\tuser.email later@corp.com\r\n",
        );
        assert_eq!(s.global.name.as_deref(), Some("Ada"));
        assert_eq!(s.global.email, None);
        assert_eq!(s.local.name, None);
        assert_eq!(s.local.email.as_deref(), Some("later@corp.com"));
    }
}
