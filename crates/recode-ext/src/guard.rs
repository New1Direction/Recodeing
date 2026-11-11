//! Files that are never shown to a model because of where they are or what they are called.
//!
//! Charts and presets come with repositories other people wrote. A chart can point at any file
//! with `@path`, and a chart or a preset can itself be a symlink to one of the reader's own
//! files. This list is what stands between such a file and the prompt.
//!
//! # Limits
//!
//! It is a list of names, not a proof. A private file with an ordinary name is not on it.

use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use std::path::Path;
use std::sync::OnceLock;

/// Globs of files that look like they hold secrets. Matched without regard to letter case
/// (`.ENV` opens `.env` on macOS and Windows), with `*` never crossing a `/`.
pub(crate) const SECRET_GLOBS: &[&str] = &[
    "**/.ssh/**",
    "**/.gnupg/**",
    "**/.aws/**",
    "**/.kube/**",
    "**/.docker/config.json",
    "**/.config/gh/hosts.yml",
    "**/.config/gcloud/**",
    "**/.config/op/**",
    "**/.config/git/credentials",
    "**/.local/share/keyrings/**",
    "**/.azure/**",
    "**/.password-store/**",
    "**/.cargo/credentials*",
    "**/.gem/credentials",
    "**/.terraform.d/credentials*",
    "**/.claude/.credentials.json",
    "**/.codex/auth.json",
    "**/.netrc",
    "**/.npmrc",
    "**/.pypirc",
    "**/.pgpass",
    "**/.my.cnf",
    "**/.vault-token",
    "**/.htpasswd",
    "**/.git-credentials",
    "**/.git/config",
    "**/.*_history",
    "**/.env",
    "**/.env.*",
    "**/.envrc",
    "**/*.pem",
    "**/*.key",
    "**/*.p12",
    "**/*.pfx",
    "**/*.keystore",
    "**/*.jks",
    "**/*.kdbx",
    "**/*.tfstate",
    "**/*.tfstate.*",
    "**/*.tfvars",
    "**/id_rsa*",
    "**/id_dsa*",
    "**/id_ecdsa*",
    "**/id_ed25519*",
    "**/secrets.json",
];

/// Whether `path` is on the built-in list. Pass the real path, with symlinks resolved, so that a
/// link with a harmless name is judged by what it points at.
pub(crate) fn looks_like_a_secret(path: &Path) -> bool {
    static SET: OnceLock<GlobSet> = OnceLock::new();
    SET.get_or_init(|| {
        let mut builder = GlobSetBuilder::new();
        for pattern in SECRET_GLOBS {
            // The patterns are constants and a unit test checks that every one compiles, so
            // nothing is ever left out here.
            if let Ok(glob) = GlobBuilder::new(pattern)
                .literal_separator(true)
                .case_insensitive(true)
                .build()
            {
                builder.add(glob);
            }
        }
        builder.build().unwrap_or_else(|_| GlobSet::empty())
    })
    .is_match(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_pattern_compiles() {
        for pattern in SECRET_GLOBS {
            assert!(
                GlobBuilder::new(pattern)
                    .literal_separator(true)
                    .case_insensitive(true)
                    .build()
                    .is_ok(),
                "{pattern}"
            );
        }
    }

    #[test]
    fn secrets_are_recognised_whatever_the_case() {
        for path in [
            "/home/u/.ssh/id_rsa",
            "/home/u/.SSH/config",
            "/home/u/.aws/credentials",
            "/Users/u/p/.env",
            "/Users/u/p/.ENV.local",
            "/Users/u/p/certs/Server.PEM",
            "/Users/u/p/.git/config",
            "/Users/u/.zsh_history",
            "/Users/u/.config/gh/hosts.yml",
            "/w/infra/prod.tfvars",
            "/w/ID_ED25519.pub",
            "/data/recode/secrets.json",
        ] {
            assert!(looks_like_a_secret(Path::new(path)), "{path}");
        }
        for path in [
            "/home/u/p/AGENTS.md",
            "/home/u/p/docs/environment.md",
            "/home/u/p/src/key.rs",
            "/home/u/p/.github/workflows/ci.yml",
            "/home/u/p/.gitignore",
            "/home/u/p/keys.md",
        ] {
            assert!(!looks_like_a_secret(Path::new(path)), "{path}");
        }
    }
}
