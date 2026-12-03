//! Recognising GitHub in the URL of a remote.

/// The owner and name of a repository.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Slug {
    pub(super) owner: String,
    pub(super) name: String,
}

/// Reads the repository out of any of the forms git accepts, if it is on github.com.
pub(super) fn parse(url: &str) -> Option<Slug> {
    let rest = match url.split_once("://") {
        Some((_, rest)) => rest.to_owned(),
        // `git@github.com:owner/name`
        None => url.replacen(':', "/", 1),
    };
    let (host, path) = rest.split_once('/')?;
    let host = host.rsplit_once('@').map_or(host, |(_, host)| host);
    let host = host.split_once(':').map_or(host, |(host, _)| host);
    if !host.eq_ignore_ascii_case("github.com") && !host.eq_ignore_ascii_case("ssh.github.com") {
        return None;
    }
    let path = path.trim_matches('/');
    let (owner, name) = path.strip_suffix(".git").unwrap_or(path).split_once('/')?;
    let valid = |part: &str| {
        // They also end up in the name of a directory.
        !part.is_empty()
            && !part.starts_with('.')
            && part.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
    };
    (valid(owner) && (valid(name) || name == ".github"))
        .then(|| Slug { owner: owner.to_owned(), name: name.to_owned() })
}

#[cfg(test)]
mod tests {
    use super::{Slug, parse};

    #[test]
    fn github_is_recognised_however_it_is_written() {
        for url in [
            "https://github.com/ana/app",
            "https://github.com/ana/app.git",
            "https://token@github.com/ana/app.git/",
            "git@github.com:ana/app.git",
            "ssh://git@github.com:22/ana/app",
            "ssh://git@ssh.github.com:443/ana/app.git",
            "git://GitHub.com/ana/app",
        ] {
            let expected = Slug { owner: "ana".to_owned(), name: "app".to_owned() };
            assert_eq!(parse(url), Some(expected), "{url}");
        }
    }

    #[test]
    fn nothing_else_is() {
        for url in [
            "https://gitlab.com/ana/app",
            "https://github.com.evil.example/ana/app",
            "https://evil.example/github.com/ana/app",
            "https://github.com/ana",
            "https://github.com/ana/..",
            "https://github.com/ana/app/more",
            "/srv/git/app.git",
            "C:\\git\\app",
            "",
        ] {
            assert_eq!(parse(url), None, "{url}");
        }
    }
}
