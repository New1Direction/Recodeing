//! Shapes of credentials that only a look at what goes out knows, and ordinary text that is like them.

mod outgoing_repo;

use outgoing_repo::{Repo, found, passes, pattern};
use recode_tape::outgoing::{check_default, credentials, shown_path, text_of};
use recode_tape::redact::is_clean_str;

/// 20 characters or more, as a service makes them.
const TOKENS: [&str; 5] = [
    "0123456789abcdef0123456789abcdef01234567",
    "fixture-First1Row2Next3Tile4Only",
    "ATBBq7Zx2mNw9PfK3sVd8RtYb1Lc",
    "7f3k2m5q8r1t4w6y9b2d5g7j0l3n6p8s1u4x7z2c5e8h0",
    "3f2504e0-4f89-11d3-9a0c-0305e82c3301",
];

#[test]
fn a_login_in_an_address_is_found_whatever_is_in_it() {
    for (address, secret) in [
        ("redis://:p4ssw0rd@cache.invalid:6379/0", "p4ssw0rd"),
        ("rediss://:pa/ss9word@cache.invalid", "ss9word"),
        ("postgres://app:pa/ss9word@db.invalid/app", "ss9word"),
        ("postgres://app:pa[ss9word@db.invalid/app", "ss9word"),
        ("postgres://app:p]a/ss9word@db.invalid/app", "ss9word"),
        ("postgres://app:8080a/ss9word@db.invalid/app", "ss9word"),
        ("postgres://app:hunter2@db.invalid/app", "hunter2"),
    ] {
        for text in [address.to_owned(), format!("cache: \"{address}\",\n")] {
            assert_eq!(credentials(&text), 1, "{text}");
        }
        let shown = shown_path(address);
        assert!(!shown.contains(secret), "{shown}");
        assert!(shown.contains(".invalid"), "{shown}");
    }
    for token in TOKENS {
        for end in ["", ":", ":x"] {
            let address = format!("https://{token}{end}@git.invalid/team/app.git");
            assert_eq!(credentials(&address), 1, "{address}");
            let shown = shown_path(&address);
            assert!(!shown.contains(token), "{shown}");
        }
    }
}

#[test]
fn an_ordinary_address_is_no_credential() {
    for text in [
        "git@github.com:team/app.git",
        "ssh://git@github.com/team/app.git",
        "ssh://git@host.invalid:2222/team/app@v1.git",
        "git+ssh://git@github.com:team/app.git#v1",
        "https://user@host.invalid/x",
        "https://$TOKEN@host.invalid/x",
        "https://${TOKEN}@host.invalid/x",
        "https://${{ secrets.TOKEN }}@host.invalid/x",
        "https://{token}@host.invalid/x",
        "https://<token>@host.invalid/x",
        "https://x-access-token@github.com/team/app",
        "https://YOUR_PERSONAL_ACCESS_TOKEN@github.com/team/app",
        "https://some-long-company-name-2024@dev.azure.com/team/app",
        "https://JohnSmithAndCompany2024@bitbucket.org/team/app",
        "https://build-01-deploy-02-user-03@host.invalid/x",
        "https://example.com/@name",
        "https://example.com:8443/@name/post",
        "https://example.com:8443/a/b@c.d",
        "http://localhost:3000/@vite/client",
        "http://localhost:${port}/@vite/client",
        "http://localhost:${port}/lodash@4.17.21",
        "http://localhost:PORT/lodash@4.17.21",
        "http://{host}:{port}/lodash@4.17.21",
        "http://%s:%d/lodash@4.17.21",
        "http://[::1]:8080/a@b",
        "https://registry.invalid:4873/@scope/pkg/-/pkg-1.0.0.tgz",
        "docker://registry.invalid:5000/app@sha256:0123456789abcdef0123456789abcdef",
        "file://C:/Users/someone@work/x",
        "redis://:$REDIS_PASSWORD@cache.invalid",
        "redis://:${REDIS_PASSWORD}@cache.invalid",
        "redis://:{password}@cache.invalid",
        "redis://:%s@cache.invalid",
        "redis://:password@cache.invalid",
        "redis://:<password>@cache.invalid",
        "redis://:REDIS_PASSWORD@cache.invalid",
        "redis://cache.invalid:6379/0",
        // The address that a program reports its errors to. It is in every page of a web app.
        "https://0123456789abcdef0123456789abcdef@o12345.ingest.sentry.io/6789",
        "dsn: 'https://0123456789abcdef0123456789abcdef@errors.invalid/12'",
        "Write to someone@example.com: see https://example.com.",
    ] {
        assert_eq!(credentials(text), 0, "{text}");
    }
}

/// A line of a private key.
fn line() -> String {
    "MIIEowIBAAKCAQEA".repeat(4)
}

fn header(kind: &str) -> String {
    format!("-----BEGIN {kind}-----")
}

#[test]
fn a_private_key_is_found_however_it_is_wrapped() {
    let (line, plain) = (line(), header("PRIVATE KEY"));
    let pgp = header("PGP PRIVATE KEY BLOCK");
    let (first, second) = line.split_at(32);
    let putty = "PuTTY-User-Key-File-3: ssh-ed25519\nEncryption: none\nComment: work\nPublic-Lines: 1\nAAAAC3NzaC1lZDI1NTE5\nPrivate-Lines: 1\n";
    for text in [
        format!("{plain}\n{first}\n{second}\n"),
        format!("{plain}\r\n{first}\r\n{second}\r\n"),
        format!("KEY = \"{plain}\\n{first}\\n{second}\\n\""),
        format!("\"{plain}\\n\" +\n  \"{first}\\n\" +\n  \"{second}\\n\""),
        format!("{plain}\n{0}\n{0}\n{0}\n", "MIIEowIBAAKCAQ0A"),
        format!(
            "{pgp}\nVersion: 1\nComment: {}\n\n{line}\n",
            "word ".repeat(400)
        ),
        format!("{pgp}\n{}\n{line}\n", "Comment: some words\n".repeat(200)),
        format!("{putty}{}\nPrivate-MAC: 00\n", &line[..48]),
        format!("{}{}\r\n", putty.replace('\n', "\r\n"), &line[..48]),
        format!("KEY = '{}{}\\n'", putty.replace('\n', "\\n"), &line[..48]),
    ] {
        assert_eq!(credentials(&text), 1, "{text}");
    }
    let names = "convertPrivateKeyToPkcs8Format(readPrivateKeyFromFile)";
    for text in [
        format!("if (text.includes('{plain}')) {{\n  {names};\n}}\n"),
        format!(
            "{plain}\n...\n{}\n",
            header("PRIVATE KEY").replace("BEGIN", "END")
        ),
        format!("{pgp}\nComment: {}\n", "word ".repeat(400)),
        format!(
            "[\n  '{plain}',\n  'someNameOfAThing',\n  'theNameOfAnother1',\n  'aThirdNameOfOne2',\n]\n"
        ),
        "if (text.startsWith('PuTTY-User-Key-File-')) read(text);\n// Private-Lines: 1\n".into(),
        "PuTTY-User-Key-File-3: the first line of a key. `Private-Lines: 8` comes later.\n".into(),
    ] {
        assert_eq!(credentials(&text), 0, "{text}");
    }
}

#[test]
fn text_with_four_bytes_for_each_letter_is_read() {
    let text = format!(
        "name: \u{fc}\nredis://:p4ssw0rd@cache.invalid\n{}\n{}\n",
        header("PRIVATE KEY"),
        line()
    );
    let little: Vec<u8> = text
        .chars()
        .flat_map(|c| (c as u32).to_le_bytes())
        .collect();
    let big: Vec<u8> = text
        .chars()
        .flat_map(|c| (c as u32).to_be_bytes())
        .collect();
    for bytes in [little, big] {
        assert_eq!(credentials(&text_of(&bytes)), 2);
        let inside = [&b"\x7fELF\0\0\0\x01"[..], &bytes, b"\0\0\x02"].concat();
        assert_eq!(credentials(&text_of(&inside)), 2);
    }
}

#[test]
fn a_saved_conversation_with_such_a_text_can_go_on() {
    // A conversation is refused as a whole if `is_clean` does not hold for all that was said in it. So what is
    // only known here must not be known there.
    for text in [
        "redis://:p4ssw0rd@cache.invalid".to_owned(),
        "postgres://app:pa/ss9word@db.invalid/app".to_owned(),
        format!("https://{}@git.invalid/x", TOKENS[0]),
    ] {
        assert!(is_clean_str(&text), "{text}");
        assert_eq!(credentials(&text), 1, "{text}");
    }
}

#[test]
fn a_push_is_refused_for_such_a_text_and_lets_an_old_one_through() {
    let repo = Repo::new();
    repo.write("a.yml", "cache: redis://:p4ssw0rd@cache.invalid:6379/0\n");
    repo.commit("cache");
    assert_eq!(found(repo.check()), [pattern("a.yml")]);
    repo.git(&["push", "-q", "origin", "main"]);
    repo.write("a.yml", "cache: redis://:p4ssw0rd@other.invalid:6380/1\n");
    repo.commit("more");
    passes(repo.check());

    // What Git says about an address is shown without its login.
    repo.write("b.yml", "cache: redis://:p4ssw0rd@cache.invalid:6379/0\n");
    repo.commit("another file");
    let address = "https://app:pa/ss9word@127.0.0.1:1/x.git";
    repo.git(&["config", "branch.main.pushRemote", address]);
    let message = check_default(&repo.work).unwrap_err().to_string();
    assert!(message.contains("127.0.0.1"), "{message}");
    assert!(!message.contains("ss9word"), "{message}");
}
