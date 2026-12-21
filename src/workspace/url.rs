//! Normalizes remote URLs so every clone of the same repository lands in the same group,
//! whatever protocol or URL style it was cloned with.

#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct RemoteKey {
    /// Lowercased `host/org/.../repo`; the grouping key.
    pub key: String,
    /// The repository name (last path segment), original case.
    pub name: String,
    /// The segments between host and repo (org/project or owner), original case.
    pub context: String,
}

pub fn normalize(url: &str) -> Option<RemoteKey> {
    let url = url.trim();
    if url.is_empty() {
        return None;
    }

    let (host, path) = split_host_path(url)?;
    let mut host = host.to_lowercase();
    let mut segs: Vec<String> = path.split('/').filter(|s| !s.is_empty()).map(percent_decode).collect();

    if let Some(last) = segs.last_mut()
        && let Some(stripped) = last.strip_suffix(".git")
    {
        *last = stripped.to_string();
    }

    // Azure DevOps has several equivalent spellings.
    if host == "ssh.dev.azure.com" || host == "vs-ssh.visualstudio.com" {
        // v3/{org}/{project}/{repo}
        if segs.first().map(|s| s.eq_ignore_ascii_case("v3")).unwrap_or(false) {
            segs.remove(0);
        }
        host = "dev.azure.com".into();
    } else if let Some(org) = host.strip_suffix(".visualstudio.com") {
        // https://{org}.visualstudio.com/[DefaultCollection/]{project}/_git/{repo}
        let org = org.to_string();
        segs.retain(|s| !s.eq_ignore_ascii_case("DefaultCollection"));
        segs.insert(0, org);
        host = "dev.azure.com".into();
    }
    if host == "dev.azure.com" {
        segs.retain(|s| s != "_git");
        // https://dev.azure.com/{org}/_git/{repo} means project == repo.
        if segs.len() == 2 {
            let repo = segs[1].clone();
            segs.insert(1, repo);
        }
    }

    let name = segs.last()?.clone();
    let context = segs[..segs.len() - 1].join("/");
    let key = std::iter::once(host.clone()).chain(segs.iter().cloned()).collect::<Vec<_>>().join("/").to_lowercase();
    Some(RemoteKey { key, name, context })
}

/// Returns (host, path). Local paths use host "local".
fn split_host_path(url: &str) -> Option<(String, String)> {
    if let Some(rest) = url.strip_prefix("file://") {
        return Some(("local".into(), rest.replace('\\', "/")));
    }
    if let Some(idx) = url.find("://") {
        let rest = &url[idx + 3..];
        let (authority, path) = match rest.find('/') {
            Some(i) => (&rest[..i], &rest[i..]),
            None => (rest, ""),
        };
        let host = authority.rsplit('@').next().unwrap_or(authority);
        let host = host.split(':').next().unwrap_or(host);
        return Some((host.to_string(), path.to_string()));
    }
    // Windows drive path (C:\... or C:/...)
    let b = url.as_bytes();
    if b.len() >= 2 && b[1] == b':' && b[0].is_ascii_alphabetic() {
        return Some(("local".into(), url.replace('\\', "/")));
    }
    if url.starts_with('/') || url.starts_with('.') || url.starts_with('\\') {
        return Some(("local".into(), url.replace('\\', "/")));
    }
    // scp-like: [user@]host:path
    if let Some(colon) = url.find(':') {
        let (left, path) = (&url[..colon], &url[colon + 1..]);
        let host = left.rsplit('@').next().unwrap_or(left);
        return Some((host.to_string(), path.to_string()));
    }
    None
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
            if let Ok(v) = u8::from_str_radix(hex, 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(u: &str) -> String {
        normalize(u).unwrap().key
    }

    #[test]
    fn azure_forms_are_equivalent() {
        let expected = "dev.azure.com/contoso/my project/beam";
        for u in [
            "https://dev.azure.com/contoso/My%20Project/_git/Beam",
            "https://contoso@dev.azure.com/contoso/My%20Project/_git/Beam",
            "https://contoso.visualstudio.com/My%20Project/_git/Beam",
            "https://contoso.visualstudio.com/DefaultCollection/My%20Project/_git/Beam",
            "git@ssh.dev.azure.com:v3/contoso/My%20Project/Beam",
            "contoso@vs-ssh.visualstudio.com:v3/contoso/My%20Project/Beam",
            "ssh://git@ssh.dev.azure.com:22/v3/contoso/My%20Project/Beam",
        ] {
            assert_eq!(key(u), expected, "{u}");
        }
        let k = normalize("https://dev.azure.com/contoso/My%20Project/_git/Beam").unwrap();
        assert_eq!(k.name, "Beam");
        assert_eq!(k.context, "contoso/My Project");
    }

    #[test]
    fn azure_project_named_like_repo() {
        assert_eq!(key("https://dev.azure.com/contoso/_git/Beam"), "dev.azure.com/contoso/beam/beam");
    }

    #[test]
    fn github_forms_are_equivalent() {
        let expected = "github.com/jcub1011/knockbox";
        for u in [
            "https://github.com/jcub1011/KnockBox",
            "https://github.com/jcub1011/KnockBox.git",
            "https://github.com/jcub1011/KnockBox/",
            "git@github.com:jcub1011/KnockBox.git",
            "ssh://git@github.com/jcub1011/KnockBox.git",
        ] {
            assert_eq!(key(u), expected, "{u}");
        }
    }

    #[test]
    fn local_paths() {
        assert_eq!(normalize("C:\\repos\\bare.git").unwrap().name, "bare");
        assert_eq!(normalize("/srv/git/thing.git").unwrap().key, "local/srv/git/thing");
    }

    #[test]
    fn empty_is_none() {
        assert!(normalize("  ").is_none());
    }
}
