//! The name Git gives to a file's content, so that a file can be compared with what a checkpoint has
//! without another Git for each.

use std::io::{ErrorKind, Read, Result, Write};
use std::path::Path;

/// How long a name is in a repository that uses SHA-256.
const SHA256_CHARS: usize = 64;
const AT_ONCE: usize = 64 * 1024;

/// The name of what is in `file`, or of where it leads when it `is_link`. `like` is a name from the same
/// repository.
pub(in crate::changes_api) fn id_of(file: &Path, is_link: bool, like: &str) -> Result<String> {
    if is_link {
        let to = std::fs::read_link(file)?;
        let to = to.as_os_str().as_encoded_bytes();
        return id(to, to.len() as u64, like);
    }
    let file = std::fs::File::open(file)?;
    let size = file.metadata()?.len();
    id(file, size, like)
}

fn id(from: impl Read, size: u64, like: &str) -> Result<String> {
    if like.len() == SHA256_CHARS {
        let mut hash = <sha2::Sha256 as sha2::Digest>::new();
        feed(from, size, |bytes| sha2::Digest::update(&mut hash, bytes))?;
        return Ok(hex::encode(sha2::Digest::finalize(hash)));
    }
    let mut hash = <sha1::Sha1 as sha1::Digest>::new();
    feed(from, size, |bytes| sha1::Digest::update(&mut hash, bytes))?;
    Ok(hex::encode(sha1::Digest::finalize(hash)))
}

/// What Git hashes: the kind, the size and the content. A file that grew or shrank meanwhile is an error.
fn feed(mut from: impl Read, size: u64, mut hash: impl FnMut(&[u8])) -> Result<()> {
    let mut head = Vec::new();
    write!(head, "blob {size}\0")?;
    hash(&head);
    let mut read = 0;
    let mut bytes = vec![0; AT_ONCE];
    loop {
        let count = from.read(&mut bytes)?;
        if count == 0 {
            break;
        }
        hash(&bytes[..count]);
        read += count as u64;
    }
    match read == size {
        true => Ok(()),
        false => Err(ErrorKind::UnexpectedEof.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// As `git hash-object` names them, with and without `--object-format=sha256`.
    #[test]
    fn a_name_is_the_one_git_gives() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a");
        for (text, sha1, sha256) in [
            (
                "",
                "e69de29bb2d1d6434b8b29ae775ad8c2e48c5391",
                "473a0f4c3be8a93681a267e3b1e9a7dcda1185436fe141f7749120a303721813",
            ),
            (
                "hello\n",
                "ce013625030ba8dba906f756967f9e9ca394464a",
                "2cf8d83d9ee29543b34a87727421fdecb7e3f3a183d337639025de576db9ebb4",
            ),
        ] {
            std::fs::write(&file, text).unwrap();
            assert_eq!(id_of(&file, false, sha1).unwrap(), sha1);
            assert_eq!(id_of(&file, false, sha256).unwrap(), sha256);
        }
    }
}
