//! What a registry names its content by: repository names, tags and
//! digests, in the grammar of the Distribution Spec.

use std::fmt::Write;

use url::{Position, Url};

/// The name of a repository, such as `library/app`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepoName(String);

impl RepoName {
    /// The most characters the registry's host, a `/` and a repository name
    /// have together. Many clients refuse a longer image name.
    pub const MAX_QUALIFIED_LEN: usize = 255;

    /// Takes a name that follows the grammar, whatever its length.
    pub fn parse(name: &str) -> Option<Self> {
        name.split('/')
            .all(is_component)
            .then(|| Self(name.to_owned()))
    }

    /// The most characters a name has in a registry that clients reach at
    /// `external_url`, so that it fits in [`Self::MAX_QUALIFIED_LEN`]
    /// together with the host and the port of that URL.
    pub fn max_len(external_url: &Url) -> usize {
        let host = &external_url[Position::BeforeHost..Position::AfterPort];
        Self::MAX_QUALIFIED_LEN.saturating_sub(host.len() + 1)
    }

    /// The name as text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Whether `component` is runs of lower-case letters and digits with one
/// separator between them: `.`, `_`, `__` or any number of `-`.
fn is_component(component: &str) -> bool {
    let mut rest = component.as_bytes();
    loop {
        let run = rest
            .iter()
            .take_while(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
            .count();
        if run == 0 {
            return false;
        }
        rest = &rest[run..];
        let separator = match rest {
            [] => return true,
            [b'.', ..] => 1,
            [b'_', b'_', ..] => 2,
            [b'_', ..] => 1,
            [b'-', ..] => rest.iter().take_while(|&&byte| byte == b'-').count(),
            _ => return false,
        };
        rest = &rest[separator..];
    }
}

/// A tag, such as `latest` or `v1.2.3`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tag(String);

impl Tag {
    /// The most characters a tag has.
    pub const MAX_LEN: usize = 128;

    /// Takes a tag that follows the grammar.
    pub fn parse(tag: &str) -> Option<Self> {
        let mut bytes = tag.bytes();
        let first = bytes.next()?;
        let valid = tag.len() <= Self::MAX_LEN
            && (first.is_ascii_alphanumeric() || first == b'_')
            && bytes.all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte));
        valid.then(|| Self(tag.to_owned()))
    }

    /// The tag as text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A hash algorithm that a digest can name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Algorithm {
    /// SHA-256, the algorithm of nearly every digest.
    Sha256,
    /// SHA-512.
    Sha512,
}

impl Algorithm {
    /// Takes the name of an algorithm shelter knows.
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "sha256" => Some(Self::Sha256),
            "sha512" => Some(Self::Sha512),
            _ => None,
        }
    }

    /// The name of the algorithm, which a digest starts with.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Sha256 => "sha256",
            Self::Sha512 => "sha512",
        }
    }

    /// The number of bytes in a hash of the algorithm.
    pub fn hash_len(self) -> usize {
        match self {
            Self::Sha256 => 32,
            Self::Sha512 => 64,
        }
    }
}

/// The digest of a blob or a manifest: the algorithm, `sha256` or `sha512`,
/// a `:` and the hash in lower-case hex.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Digest {
    algorithm: Algorithm,
    text: String,
}

impl Digest {
    /// Takes a digest of an algorithm shelter knows, in the one spelling it
    /// stores.
    pub fn parse(digest: &str) -> Option<Self> {
        let (algorithm, hash) = digest.split_once(':')?;
        let algorithm = Algorithm::parse(algorithm)?;
        let valid = hash.len() == 2 * algorithm.hash_len()
            && hash
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'));
        valid.then(|| Self {
            algorithm,
            text: digest.to_owned(),
        })
    }

    /// The digest of the content that `algorithm` hashes to `hash`, or
    /// nothing if `hash` doesn't have the length of the algorithm's hashes.
    pub fn from_hash(algorithm: Algorithm, hash: &[u8]) -> Option<Self> {
        if hash.len() != algorithm.hash_len() {
            return None;
        }
        let mut text = format!("{}:", algorithm.as_str());
        for byte in hash {
            write!(text, "{byte:02x}").ok()?;
        }
        Some(Self { algorithm, text })
    }

    /// The algorithm the digest names.
    pub fn algorithm(&self) -> Algorithm {
        self.algorithm
    }

    /// The digest as text, with its algorithm.
    pub fn as_str(&self) -> &str {
        &self.text
    }
}

/// What a request names a manifest by.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reference {
    /// A tag of the repository.
    Tag(Tag),
    /// The digest of the manifest.
    Digest(Digest),
}

impl Reference {
    /// Takes a digest, which has a `:`, or else a tag.
    pub fn parse(reference: &str) -> Option<Self> {
        match reference.contains(':') {
            true => Digest::parse(reference).map(Self::Digest),
            false => Tag::parse(reference).map(Self::Tag),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takes_a_repository_name_of_the_spec_grammar() {
        for name in [
            "app",
            "library/app",
            "a/b/c/d",
            "0",
            "a.b",
            "a_b",
            "a__b",
            "a-b",
            "a---b",
            "a.b-c_d__e/f0",
            "blobs/uploads",
            "manifests",
        ] {
            assert_eq!(RepoName::parse(name).unwrap().as_str(), name);
        }
        for name in [
            "", "/", "a/", "/a", "a//b", "App", "a..b", "a___b", "a._b", "a-_b", "a.", "a-", "a_",
            ".a", "-a", "_a", "_catalog", "a b", "a:b", "a@b", "é",
        ] {
            assert_eq!(RepoName::parse(name), None, "{name}");
        }
    }

    #[test]
    fn leaves_room_for_the_registry_host_in_a_repository_name() {
        let max_len = |url: &str| RepoName::max_len(&Url::parse(url).unwrap());
        assert_eq!(max_len("https://registry.example.com"), 234);
        assert_eq!(max_len("https://registry.example.com:443"), 234);
        assert_eq!(max_len("http://registry.example.org:5000"), 229);
        assert_eq!(max_len("http://[::1]:5000"), 244);
        assert_eq!(max_len(&format!("https://{}", "a".repeat(254))), 0);
        assert_eq!(max_len(&format!("https://{}", "a".repeat(300))), 0);
    }

    #[test]
    fn takes_a_tag_of_the_spec_grammar() {
        let longest = "a".repeat(128);
        for tag in ["latest", "v1.2.3", "_", "0", "A-b_c.d", "a--", &longest] {
            assert_eq!(Tag::parse(tag).unwrap().as_str(), tag);
        }
        let too_long = "a".repeat(129);
        for tag in ["", ".a", "-a", "a/b", "a:b", "a b", "a+b", "é", &too_long] {
            assert_eq!(Tag::parse(tag), None, "{tag}");
        }
    }

    #[test]
    fn takes_a_sha256_or_sha512_digest_in_lower_case_hex() {
        let sha256 = format!("sha256:{}", "0123456789abcdef".repeat(4));
        let sha512 = format!("sha512:{}", "0123456789abcdef".repeat(8));
        for (digest, algorithm) in [(&sha256, Algorithm::Sha256), (&sha512, Algorithm::Sha512)] {
            let parsed = Digest::parse(digest).unwrap();
            assert_eq!(parsed.as_str(), digest);
            assert_eq!(parsed.algorithm(), algorithm);
        }
        for digest in [
            "",
            "sha256",
            "sha256:",
            &sha256[7..],
            &sha256[..70],
            &format!("{sha256}0"),
            &sha256.to_uppercase(),
            &sha256.replace("sha256", "SHA256"),
            &sha256.replace("sha256", "sha512"),
            &sha512.replace("sha512", "sha256"),
            &sha256.replace("sha256", "sha384"),
            &sha256.replace('f', "g"),
            &format!(" {sha256}"),
        ] {
            assert_eq!(Digest::parse(digest), None, "{digest}");
        }
    }

    #[test]
    fn takes_a_digest_or_a_tag_as_a_reference() {
        let digest = format!("sha256:{}", "0123456789abcdef".repeat(4));
        assert_eq!(
            Reference::parse(&digest),
            Some(Reference::Digest(Digest::parse(&digest).unwrap()))
        );
        assert_eq!(
            Reference::parse("v1.2"),
            Some(Reference::Tag(Tag::parse("v1.2").unwrap()))
        );
        for reference in ["", "a:b", "sha256:00", "-a", "a/b"] {
            assert_eq!(Reference::parse(reference), None, "{reference}");
        }
    }

    #[test]
    fn names_the_algorithms_it_knows() {
        for (name, algorithm) in [("sha256", Algorithm::Sha256), ("sha512", Algorithm::Sha512)] {
            assert_eq!(Algorithm::parse(name), Some(algorithm));
            assert_eq!(algorithm.as_str(), name);
        }
        for name in ["", "sha384", "SHA256", "sha256:", "md5"] {
            assert_eq!(Algorithm::parse(name), None, "{name}");
        }
    }

    #[test]
    fn spells_a_hash_as_a_digest() {
        let digest = Digest::from_hash(Algorithm::Sha256, &[0xab; 32]).unwrap();
        assert_eq!(digest.as_str(), format!("sha256:{}", "ab".repeat(32)));
        assert_eq!(Digest::parse(digest.as_str()), Some(digest));

        let digest = Digest::from_hash(Algorithm::Sha512, &[0x0f; 64]).unwrap();
        assert_eq!(digest.as_str(), format!("sha512:{}", "0f".repeat(64)));

        assert_eq!(Digest::from_hash(Algorithm::Sha256, &[0; 64]), None);
        assert_eq!(Digest::from_hash(Algorithm::Sha512, &[0; 32]), None);
    }
}
