//! Azure DevOps integration: list the repositories in an organization so they can be cloned
//! without copying URLs by hand.
//!
//! Authentication reuses what the user already has, in order:
//! 1. `AZURE_DEVOPS_EXT_PAT` (the variable the `az devops` extension uses),
//! 2. Git Credential Manager via `git credential fill` — the same credentials `git fetch` uses,
//! 3. the Azure CLI (`az account get-access-token`) for an Entra ID token.

use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use base64::Engine;
use serde::Deserialize;

use crate::git::cli::{self, GitCmd};

/// Entra ID resource id of Azure DevOps.
const AZDO_RESOURCE: &str = "499b84ac-1321-427f-aa17-267ca6975798";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AzRepo {
    pub org: String,
    pub project: String,
    pub name: String,
    pub https_url: String,
    pub ssh_url: String,
    pub default_branch: Option<String>,
    pub size: u64,
}

/// An organization's repositories and the credential source that worked.
#[derive(Debug, Clone)]
pub struct RepoList {
    pub repos: Vec<AzRepo>,
    pub auth: &'static str,
}

#[derive(Debug, Clone)]
enum Auth {
    Basic { user: String, pass: String, source: &'static str },
    Bearer { token: String, source: &'static str },
}

impl Auth {
    fn header(&self) -> String {
        match self {
            Auth::Basic { user, pass, .. } => {
                format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{user}:{pass}")))
            }
            Auth::Bearer { token, .. } => format!("Bearer {token}"),
        }
    }
    fn source(&self) -> &'static str {
        match self {
            Auth::Basic { source, .. } | Auth::Bearer { source, .. } => source,
        }
    }
}

/// Organization name from a name, `https://dev.azure.com/{org}[/...]`, or `{org}.visualstudio.com`.
pub fn parse_org(input: &str) -> Option<String> {
    let s = input.trim().trim_end_matches('/');
    if s.is_empty() {
        return None;
    }
    let rest = s.split_once("://").map(|(_, r)| r).unwrap_or(s);
    let rest = rest.rsplit_once('@').map(|(_, r)| r).unwrap_or(rest);
    let mut parts = rest.split('/');
    let host = parts.next()?.to_lowercase();
    let org = if host == "dev.azure.com" {
        parts.next()?.to_string()
    } else if let Some(org) = host.strip_suffix(".visualstudio.com") {
        org.to_string()
    } else if !rest.contains('/') && !rest.contains('.') {
        rest.to_string()
    } else {
        return None;
    };
    (!org.is_empty() && org.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')).then_some(org)
}

/// Organizations referenced by remote keys of the form `dev.azure.com/{org}/...`, with the
/// original casing taken from the key's context.
pub fn orgs_from_remotes<'a>(remotes: impl Iterator<Item = &'a crate::workspace::url::RemoteKey>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for r in remotes {
        if r.key.starts_with("dev.azure.com/")
            && let Some(org) = r.context.split('/').next().filter(|o| !o.is_empty())
            && !out.iter().any(|o| o.eq_ignore_ascii_case(org))
        {
            out.push(org.to_string());
        }
    }
    out
}

/// Organizations to offer, most useful first: recently browsed, the Azure CLI's default
/// (`az devops configure --defaults organization=...`), then those of registered clones.
pub fn known_orgs<'a>(
    recent: &[String],
    remotes: impl Iterator<Item = &'a crate::workspace::url::RemoteKey>,
) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut push = |o: String| {
        if !out.iter().any(|x| x.eq_ignore_ascii_case(&o)) {
            out.push(o);
        }
    };
    recent.iter().cloned().for_each(&mut push);
    if let Some(o) = cli_default_org() {
        push(o);
    }
    orgs_from_remotes(remotes).into_iter().for_each(&mut push);
    out
}

/// The default organization configured for the `az devops` CLI extension, read from its
/// config file (running `az` just for this takes seconds).
fn cli_default_org() -> Option<String> {
    let dir = std::env::var_os("AZURE_CONFIG_DIR")
        .map(std::path::PathBuf::from)
        .or_else(|| directories::BaseDirs::new().map(|d| d.home_dir().join(".azure")))?;
    let text = std::fs::read_to_string(dir.join("azuredevops").join("config")).ok()?;
    text.lines()
        .filter_map(|l| l.split_once('='))
        .find(|(k, _)| k.trim() == "organization")
        .and_then(|(_, v)| parse_org(v))
}

pub fn list_repos(org: &str) -> Result<RepoList> {
    let url = format!("https://dev.azure.com/{org}/_apis/git/repositories?api-version=7.1");
    let agent = agent();
    let mut errors = Vec::new();
    for source in 0..3 {
        let auth = match source {
            0 => pat_from_env(),
            1 => git_credential(org).map_err(|e| errors.push(format!("Git Credential Manager: {e}"))).ok(),
            _ => az_token().map_err(|e| errors.push(format!("Azure CLI: {e}"))).ok(),
        };
        let Some(auth) = auth else { continue };
        // The credential store is never written to (no `git credential approve/reject`): a
        // failure here must not erase a login that still works for git itself.
        match fetch(&agent, &url, &auth) {
            Ok(body) => return Ok(RepoList { repos: parse_repos(org, &body)?, auth: auth.source() }),
            Err(FetchError::Auth(msg)) => errors.push(format!("{}: {msg}", auth.source())),
            Err(FetchError::Other(e)) => return Err(e),
        }
    }
    if errors.is_empty() {
        bail!("no credentials available for {org}");
    }
    Err(anyhow!("could not sign in to {org}: {}", errors.join("; ")))
}

fn agent() -> ureq::Agent {
    let tls = ureq::tls::TlsConfig::builder()
        // Windows' own TLS stack and certificate store, so corporate roots and inspection
        // proxies work exactly as they do for git.
        .provider(ureq::tls::TlsProvider::NativeTls)
        .root_certs(ureq::tls::RootCerts::PlatformVerifier)
        .build();
    ureq::Agent::config_builder()
        .tls_config(tls)
        .timeout_global(Some(Duration::from_secs(30)))
        .http_status_as_error(false)
        // Unauthenticated requests redirect to a sign-in page; treat that as an auth failure.
        .max_redirects(0)
        .build()
        .into()
}

enum FetchError {
    Auth(String),
    Other(anyhow::Error),
}

fn fetch(agent: &ureq::Agent, url: &str, auth: &Auth) -> std::result::Result<String, FetchError> {
    let mut resp = agent
        .get(url)
        .header("Authorization", &auth.header())
        .header("Accept", "application/json")
        .header("X-TFS-FedAuthRedirect", "Suppress")
        .call()
        .map_err(|e| FetchError::Other(anyhow!("request failed: {e}")))?;
    let status = resp.status().as_u16();
    let is_json = resp.headers().get("content-type").and_then(|v| v.to_str().ok()).is_some_and(|v| v.contains("json"));
    match status {
        // Azure DevOps answers bad credentials with 203 + an HTML sign-in page.
        200 if is_json => {
            resp.body_mut().read_to_string().map_err(|e| FetchError::Other(anyhow!("reading response: {e}")))
        }
        200 | 203 | 302 | 401 => Err(FetchError::Auth(format!("not authorized (HTTP {status})"))),
        403 => Err(FetchError::Auth("access denied (HTTP 403)".into())),
        404 => Err(FetchError::Other(anyhow!("organization not found (HTTP 404)"))),
        s => Err(FetchError::Other(anyhow!("unexpected HTTP {s}"))),
    }
}

fn pat_from_env() -> Option<Auth> {
    std::env::var("AZURE_DEVOPS_EXT_PAT").ok().filter(|p| !p.trim().is_empty()).map(|pass| Auth::Basic {
        user: String::new(),
        pass,
        source: "AZURE_DEVOPS_EXT_PAT",
    })
}

fn credential_input(org: &str) -> String {
    format!("protocol=https\nhost=dev.azure.com\npath={org}\n\n")
}

/// Ask git's credential helper (normally GCM) for this organization's credentials. GCM may show
/// its sign-in window if nothing is cached, exactly as it would for `git fetch`.
fn git_credential(org: &str) -> Result<Auth> {
    let cmd = GitCmd::new(&std::env::temp_dir(), ["credential", "fill"]).with_stdin(credential_input(org));
    let out = cli::run(&cmd)?;
    if !out.success {
        bail!("{}", out.stderr.trim().lines().last().unwrap_or("no credential helper answered"));
    }
    let mut user = String::new();
    let mut pass = None;
    for line in out.stdout.lines() {
        if let Some(v) = line.strip_prefix("username=") {
            user = v.to_string();
        } else if let Some(v) = line.strip_prefix("password=") {
            pass = Some(v.to_string());
        }
    }
    let pass = pass.ok_or_else(|| anyhow!("credential helper returned no password"))?;
    // GCM hands out Entra ID access tokens (JWTs) for Azure Repos by default; git sends those
    // as Basic, but the REST API wants them as Bearer. PATs stay Basic.
    if is_jwt(&pass) {
        Ok(Auth::Bearer { token: pass, source: "Git Credential Manager" })
    } else {
        Ok(Auth::Basic { user, pass, source: "Git Credential Manager" })
    }
}

fn is_jwt(s: &str) -> bool {
    s.starts_with("eyJ") && s.split('.').count() == 3
}

fn az_token() -> Result<Auth> {
    let mut cmd = std::process::Command::new(if cfg!(windows) { "az.cmd" } else { "az" });
    cmd.args(["account", "get-access-token", "--resource", AZDO_RESOURCE, "--query", "accessToken", "-o", "tsv"])
        .stdin(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let out = cmd.output().map_err(|_| anyhow!("az is not installed"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        bail!("{}", err.trim().lines().next().unwrap_or("az failed (try `az login`)"));
    }
    let token = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if token.is_empty() {
        bail!("az returned no token");
    }
    Ok(Auth::Bearer { token, source: "Azure CLI" })
}

#[derive(Deserialize)]
struct ApiList {
    value: Vec<ApiRepo>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ApiRepo {
    name: String,
    project: ApiProject,
    remote_url: Option<String>,
    ssh_url: Option<String>,
    default_branch: Option<String>,
    size: Option<u64>,
    is_disabled: Option<bool>,
}

#[derive(Deserialize)]
struct ApiProject {
    name: String,
}

fn parse_repos(org: &str, body: &str) -> Result<Vec<AzRepo>> {
    let list: ApiList =
        serde_json::from_str(body).map_err(|e| anyhow!("unexpected response from Azure DevOps: {e}"))?;
    let mut repos: Vec<AzRepo> = list
        .value
        .into_iter()
        .filter(|r| !r.is_disabled.unwrap_or(false))
        .map(|r| AzRepo {
            org: org.to_string(),
            https_url: r.remote_url.unwrap_or_default(),
            ssh_url: r.ssh_url.unwrap_or_default(),
            default_branch: r.default_branch.map(|b| b.trim_start_matches("refs/heads/").to_string()),
            size: r.size.unwrap_or(0),
            project: r.project.name,
            name: r.name,
        })
        .filter(|r| !r.https_url.is_empty())
        .collect();
    repos.sort_by_key(|r| (r.project.to_lowercase(), r.name.to_lowercase()));
    Ok(repos)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Live check against a real organization:
    /// `GIT_TUI_AZ_ORG=<org> cargo test azure_live -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn azure_live() {
        let Ok(org) = std::env::var("GIT_TUI_AZ_ORG") else { return };
        let t = std::time::Instant::now();
        match list_repos(&org) {
            Ok(list) => {
                println!("{} repos in {:?} via {}", list.repos.len(), t.elapsed(), list.auth);
                for r in list.repos.iter().take(3) {
                    println!(
                        "  {}/{}  url-ok={}",
                        r.project,
                        r.name,
                        crate::workspace::url::normalize(&r.https_url).is_some()
                    );
                }
            }
            Err(e) => panic!("{e:#}"),
        }
    }

    #[test]
    fn org_parsing() {
        assert_eq!(parse_org("contoso").as_deref(), Some("contoso"));
        assert_eq!(parse_org("https://dev.azure.com/contoso/").as_deref(), Some("contoso"));
        assert_eq!(parse_org("https://contoso@dev.azure.com/contoso/Proj/_git/Repo").as_deref(), Some("contoso"));
        assert_eq!(parse_org("contoso.visualstudio.com").as_deref(), Some("contoso"));
        assert_eq!(parse_org("https://github.com/x"), None);
        assert_eq!(parse_org("  "), None);
    }

    #[test]
    fn orgs_discovered_from_clones() {
        use crate::workspace::url::normalize;
        let keys: Vec<_> = [
            "https://dev.azure.com/Contoso/Proj/_git/A",
            "git@ssh.dev.azure.com:v3/contoso/Proj/B",
            "https://fabrikam.visualstudio.com/P/_git/C",
            "https://github.com/x/y",
        ]
        .iter()
        .filter_map(|u| normalize(u))
        .collect();
        assert_eq!(orgs_from_remotes(keys.iter()), vec!["Contoso".to_string(), "fabrikam".to_string()]);
    }

    #[test]
    fn jwt_detection() {
        assert!(is_jwt("eyJhbGciOi.eyJzdWIi.c2ln"));
        assert!(!is_jwt("abcdefghijklmnopqrstuvwxyz0123456789abcdefghijklmnop"));
    }

    #[test]
    fn parses_api_response_and_skips_disabled() {
        let body = r#"{"count":3,"value":[
            {"id":"1","name":"Zeta","project":{"name":"Beam"},"remoteUrl":"https://c@dev.azure.com/c/Beam/_git/Zeta","sshUrl":"git@ssh.dev.azure.com:v3/c/Beam/Zeta","defaultBranch":"refs/heads/main","size":1024},
            {"id":"2","name":"alpha","project":{"name":"Beam"},"remoteUrl":"https://c@dev.azure.com/c/Beam/_git/alpha","sshUrl":"","size":0},
            {"id":"3","name":"Old","project":{"name":"Beam"},"remoteUrl":"https://x","isDisabled":true}
        ]}"#;
        let repos = parse_repos("c", body).unwrap();
        assert_eq!(repos.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(), vec!["alpha", "Zeta"]);
        assert_eq!(repos[1].default_branch.as_deref(), Some("main"));
        assert_eq!(repos[1].org, "c");
    }
}
