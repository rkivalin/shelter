//! What a registry names its content by: repository names, tags and
//! digests, in the grammar of the Distribution Spec.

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

/// The digest of a blob or a manifest: the algorithm, `sha256` or `sha512`,
/// a `:` and the hash in lower-case hex.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Digest(String);

impl Digest {
    /// Takes a digest of an algorithm shelter knows, in the one spelling it
    /// stores.
    pub fn parse(digest: &str) -> Option<Self> {
        let (algorithm, hash) = digest.split_once(':')?;
        let len = match algorithm {
            "sha256" => 64,
            "sha512" => 128,
            _ => return None,
        };
        let valid = hash.len() == len
            && hash
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'));
        valid.then(|| Self(digest.to_owned()))
    }

    /// The digest as text, with its algorithm.
    pub fn as_str(&self) -> &str {
        &self.0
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
        for digest in [&sha256, &sha512] {
            assert_eq!(Digest::parse(digest).unwrap().as_str(), digest);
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
}
