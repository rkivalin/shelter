//! Referrers: the manifests of a repository that name another manifest as
//! their subject, such as its signatures and attestations.

use std::fmt;

use axum::extract::Request;
use axum::http::header::{CONTENT_TYPE, LINK};
use axum::http::{HeaderMap, HeaderName, HeaderValue};
use axum::response::{IntoResponse, Response};
use serde::de::{Deserializer, IgnoredAny, MapAccess, Visitor};
use serde::{Deserialize, Serialize};
use serde_json::value::{RawValue, to_raw_value};
use tokio::task::spawn_blocking;
use url::form_urlencoded;

use super::Error;
use super::endpoint::parse_digest;
use super::lists::{next_link, param};
use super::manifests::MAX_SIZE;
use crate::name::{Digest, RepoName};
use crate::server::AppState;

/// The media type of the list, which is an image index.
const INDEX: &str = "application/vnd.oci.image.index.v1+json";

/// The header that names the filters that the registry applied to a list
/// of referrers. A client applies those that it doesn't find there itself.
const OCI_FILTERS_APPLIED: HeaderName = HeaderName::from_static("oci-filters-applied");

/// `GET /v2/<name>/referrers/<digest>` lists the manifests of the
/// repository whose subject is `digest`, whether or not the repository has
/// that subject. The list is an image index with a descriptor for each
/// referrer, in the order of their digests. A descriptor has the
/// `artifactType` of its manifest, or else the media type of the config of
/// an image manifest, and the annotations of the manifest. A repository
/// that has no referrers, or that doesn't exist, has an empty list.
///
/// With `artifactType`, the list has only the referrers of that type, or of
/// one of the types when there are several, and the response says so in
/// `OCI-Filters-Applied`.
///
/// A list is at most as large as a manifest, 4 MiB. When the referrers
/// don't fit, a `Link` header with `rel="next"` names the request for
/// those that follow.
pub async fn list(
    state: &AppState,
    name: &RepoName,
    subject: &Digest,
    request: Request,
) -> Result<Response, Error> {
    let query = request.uri().query();
    let types = artifact_types(query);
    let last = param(query, "last")
        .map(|last| parse_digest(&last))
        .transpose()?;
    // The running total ends what the request reads where the manifests
    // have the size of a page together, however many referrers there are.
    let referrers = sqlx::query_as!(
        Referrer,
        r#"SELECT digest AS "digest!", media_type AS "media_type!", artifact_type,
                  size AS "size!", raw AS "raw!", matching AS "matching!"
           FROM (
               SELECT manifests.digest, manifests.media_type, manifests.artifact_type,
                      manifests.size, manifests.raw,
                      sum(manifests.size) OVER (ORDER BY manifests.digest) AS total,
                      count(*) OVER () AS matching
               FROM manifests JOIN repos ON repos.id = manifests.repo_id
               WHERE repos.name = $1 AND manifests.subject = $2 AND manifests.digest > $3
                 AND ($4::text[] IS NULL OR manifests.artifact_type = ANY ($4))
           ) AS referrers
           WHERE total <= $5::bigint OR total = size
           ORDER BY digest"#,
        name.as_str(),
        subject.as_str(),
        last.as_ref().map_or("", Digest::as_str),
        types.as_deref(),
        MAX_SIZE as i64
    )
    .fetch_all(state.db.pool())
    .await?;
    let page = spawn_blocking(move || Page::of(&referrers)).await??;

    let mut headers = HeaderMap::new();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static(INDEX));
    if types.is_some() {
        headers.insert(
            OCI_FILTERS_APPLIED,
            HeaderValue::from_static("artifactType"),
        );
    }
    if let Some(last) = &page.last {
        let path = format!("/v2/{}/referrers/{}", name.as_str(), subject.as_str());
        let types = types.iter().flatten();
        let mut query: Vec<_> = types.map(|kind| ("artifactType", kind.as_str())).collect();
        query.push(("last", last));
        headers.insert(LINK, next_link(&path, &query)?);
    }
    Ok((headers, page.index).into_response())
}

/// The artifact types that `query` asks for, if it asks for any. A type
/// with a NUL character is left out: no manifest has it, and the database
/// can't compare with it.
fn artifact_types(query: Option<&str>) -> Option<Vec<String>> {
    let named: Vec<String> = form_urlencoded::parse(query?.as_bytes())
        .filter(|(key, value)| key == "artifactType" && !value.is_empty())
        .map(|(_, value)| value.into_owned())
        .collect();
    let storable = |kind: &String| !kind.contains('\0');
    (!named.is_empty()).then(|| named.into_iter().filter(storable).collect())
}

/// A manifest that has a subject, as the database has it.
struct Referrer {
    digest: String,
    media_type: String,
    artifact_type: Option<String>,
    size: i64,
    raw: Vec<u8>,
    /// How many referrers the request matches, from this page on.
    matching: i64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Index<'a> {
    schema_version: u8,
    media_type: &'static str,
    manifests: &'a [Box<RawValue>],
}

impl<'a> Index<'a> {
    fn of(manifests: &'a [Box<RawValue>]) -> Self {
        Self {
            schema_version: 2,
            media_type: INDEX,
            manifests,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Descriptor<'a> {
    media_type: &'a str,
    digest: &'a str,
    size: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    artifact_type: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    annotations: Option<&'a RawValue>,
}

/// The one member that a list of referrers takes from a manifest itself.
#[derive(Deserialize)]
struct Annotated<'a> {
    #[serde(borrow)]
    annotations: Option<&'a RawValue>,
}

/// Annotations as clients read them: an object whose values are strings.
/// Reading one keeps nothing of it.
struct Annotations;

impl<'de> Deserialize<'de> for Annotations {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Entries;

        impl<'de> Visitor<'de> for Entries {
            type Value = Annotations;

            fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
                formatter.write_str("an object whose values are strings")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Annotations, A::Error> {
                while map.next_entry::<IgnoredAny, Text>()?.is_some() {}
                Ok(Annotations)
            }
        }

        deserializer.deserialize_map(Entries)
    }
}

/// A string, of which nothing is kept.
struct Text;

impl<'de> Deserialize<'de> for Text {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Characters;

        impl Visitor<'_> for Characters {
            type Value = Text;

            fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
                formatter.write_str("a string")
            }

            fn visit_str<E>(self, _: &str) -> Result<Text, E> {
                Ok(Text)
            }
        }

        deserializer.deserialize_str(Characters)
    }
}

/// The annotations of a manifest as it wrote them, if it has any that a
/// client can read. Go's JSON decoder, which most clients use, fails on a
/// whole list for one annotation that isn't a string.
pub fn annotations(raw: &[u8]) -> Option<&RawValue> {
    let annotations = serde_json::from_slice::<Annotated>(raw).ok()?.annotations?;
    serde_json::from_str::<Annotations>(annotations.get()).ok()?;
    Some(annotations)
}

/// One response's worth of a list of referrers.
struct Page {
    /// The image index that describes the referrers.
    index: Vec<u8>,
    /// The digest of the last referrer in the index, if more follow.
    last: Option<String>,
}

impl Page {
    /// Describes as many of `referrers`, in their order, as an index of
    /// [`MAX_SIZE`] bytes has room for, and at least one. oras reads no
    /// more than that of a list.
    fn of(referrers: &[Referrer]) -> serde_json::Result<Self> {
        let mut manifests = Vec::new();
        let mut size = serde_json::to_vec(&Index::of(&manifests))?.len();
        for referrer in referrers {
            let descriptor = to_raw_value(&Descriptor {
                media_type: &referrer.media_type,
                digest: &referrer.digest,
                size: referrer.size,
                artifact_type: referrer.artifact_type.as_deref(),
                annotations: annotations(&referrer.raw),
            })?;
            let separator = usize::from(!manifests.is_empty());
            size += descriptor.get().len() + separator;
            if size > MAX_SIZE && !manifests.is_empty() {
                break;
            }
            manifests.push(descriptor);
        }
        let matching = referrers.first().map_or(0, |first| first.matching);
        let more = (manifests.len() as i64) < matching;
        let last = referrers[..manifests.len()].last().filter(|_| more);
        Ok(Self {
            index: serde_json::to_vec(&Index::of(&manifests))?,
            last: last.map(|last| last.digest.clone()),
        })
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    const OCI_MANIFEST: &str = "application/vnd.oci.image.manifest.v1+json";

    fn referrer(n: u8, manifest: &Value, matching: i64) -> Referrer {
        let raw = manifest.to_string().into_bytes();
        Referrer {
            digest: format!("sha256:{n:064x}"),
            media_type: OCI_MANIFEST.to_owned(),
            artifact_type: Some("application/vnd.example.sbom".to_owned()),
            size: raw.len() as i64,
            raw,
            matching,
        }
    }

    fn manifests(page: &Page) -> Vec<Value> {
        let index: Value = serde_json::from_slice(&page.index).unwrap();
        assert_eq!(index["schemaVersion"], 2);
        assert_eq!(index["mediaType"], INDEX);
        assert_eq!(index.as_object().unwrap().len(), 3);
        index["manifests"].as_array().unwrap().clone()
    }

    #[test]
    fn takes_the_annotations_that_a_manifest_has() {
        for (raw, expected) in [
            (r#"{"annotations":{"a":"b"}}"#, Some(r#"{"a":"b"}"#)),
            (r#"{"annotations":{}}"#, Some("{}")),
            (
                r#"{"schemaVersion":2,"annotations": {"a" : "é\n", "é": ""} ,"x":[1]}"#,
                Some(r#"{"a" : "é\n", "é": ""}"#),
            ),
            (
                r#"{"annotations":{"a":"b","a":"c"}}"#,
                Some(r#"{"a":"b","a":"c"}"#),
            ),
            (r#"{"schemaVersion":2}"#, None),
            (r#"{"annotations":null}"#, None),
            (r#"{"annotations":{"a":1}}"#, None),
            (r#"{"annotations":{"a":"b","c":null}}"#, None),
            (r#"{"annotations":{"a":{"b":"c"}}}"#, None),
            (r#"{"annotations":["a","b"]}"#, None),
            (r#"{"annotations":"a"}"#, None),
            (r#"{"annotations":7}"#, None),
            (r#"{"config":{"annotations":{"a":"b"}}}"#, None),
            ("[]", None),
            ("", None),
        ] {
            let annotations = annotations(raw.as_bytes()).map(RawValue::get);
            assert_eq!(annotations, expected, "{raw}");
        }
    }

    #[test]
    fn describes_a_referrer_by_what_its_manifest_says() {
        let plain = json!({"schemaVersion": 2});
        let annotated = json!({"schemaVersion": 2, "annotations": {"org.example.key": "value"}});
        let untyped = Referrer {
            artifact_type: None,
            ..referrer(3, &plain, 3)
        };
        let page =
            Page::of(&[referrer(1, &plain, 3), referrer(2, &annotated, 3), untyped]).unwrap();
        assert_eq!(page.last, None);
        assert_eq!(
            manifests(&page),
            [
                json!({
                    "mediaType": OCI_MANIFEST,
                    "digest": format!("sha256:{:064x}", 1),
                    "size": plain.to_string().len(),
                    "artifactType": "application/vnd.example.sbom",
                }),
                json!({
                    "mediaType": OCI_MANIFEST,
                    "digest": format!("sha256:{:064x}", 2),
                    "size": annotated.to_string().len(),
                    "artifactType": "application/vnd.example.sbom",
                    "annotations": {"org.example.key": "value"},
                }),
                json!({
                    "mediaType": OCI_MANIFEST,
                    "digest": format!("sha256:{:064x}", 3),
                    "size": plain.to_string().len(),
                }),
            ]
        );

        let none = Page::of(&[]).unwrap();
        assert_eq!(none.last, None);
        assert!(manifests(&none).is_empty());
    }

    #[test]
    fn names_the_last_referrer_of_a_page_when_more_follow() {
        let plain = json!({"schemaVersion": 2});
        let page = Page::of(&[referrer(1, &plain, 3), referrer(2, &plain, 3)]).unwrap();
        assert_eq!(manifests(&page).len(), 2);
        assert_eq!(page.last, Some(format!("sha256:{:064x}", 2)));
    }

    #[test]
    fn ends_a_page_where_the_index_would_outgrow_a_manifest() {
        let large =
            |size: usize| json!({"schemaVersion": 2, "annotations": {"a": "b".repeat(size)}});
        let third = MAX_SIZE / 3;
        let referrers = [
            referrer(1, &large(third), 4),
            referrer(2, &large(third), 4),
            referrer(3, &large(third), 4),
            referrer(4, &large(10), 4),
        ];
        let page = Page::of(&referrers).unwrap();
        assert_eq!(manifests(&page).len(), 2);
        assert_eq!(page.last, Some(format!("sha256:{:064x}", 2)));
        assert!(page.index.len() <= MAX_SIZE);

        let page = Page::of(&referrers[2..]).unwrap();
        assert_eq!(manifests(&page).len(), 2);
        assert_eq!(page.last, Some(format!("sha256:{:064x}", 4)));

        let fitting = MAX_SIZE - 400;
        let exact = [referrer(1, &large(fitting), 2), referrer(2, &large(10), 2)];
        let alone = Page::of(&exact).unwrap();
        assert_eq!(manifests(&alone).len(), 1);
        assert!(alone.index.len() <= MAX_SIZE);

        let oversized = [referrer(1, &large(MAX_SIZE), 1)];
        let page = Page::of(&oversized).unwrap();
        assert_eq!(manifests(&page).len(), 1);
        assert_eq!(page.last, None);
    }

    #[test]
    fn fills_a_page_to_the_size_of_a_manifest() {
        let plain = json!({"schemaVersion": 2});
        let count = 40_000;
        let referrers: Vec<Referrer> = (0..count)
            .map(|n| Referrer {
                digest: format!("sha256:{n:064x}"),
                ..referrer(0, &plain, count)
            })
            .collect();
        let page = Page::of(&referrers).unwrap();
        let listed = manifests(&page).len();
        let one = serde_json::to_vec(&manifests(&page)[0]).unwrap().len() + 1;
        assert!(page.index.len() <= MAX_SIZE);
        assert!(page.index.len() + one > MAX_SIZE);
        assert_eq!(page.last, Some(format!("sha256:{:064x}", listed - 1)));
    }

    #[test]
    fn reads_the_artifact_types_that_a_request_filters_by() {
        let types = |kinds: &[&str]| Some(kinds.iter().map(|&kind| kind.to_owned()).collect());
        for (query, expected) in [
            (None, None),
            (Some(""), None),
            (Some("artifactType="), None),
            (Some("artifacttype=a&last=b"), None),
            (
                Some("artifactType=application/vnd.example.sbom"),
                types(&["application/vnd.example.sbom"]),
            ),
            (
                Some("artifactType=application%2Fvnd.example%2Bjson"),
                types(&["application/vnd.example+json"]),
            ),
            (
                Some("artifactType=a&artifactType=&artifactType=b"),
                types(&["a", "b"]),
            ),
            (Some("artifactType=a%00"), types(&[])),
            (Some("artifactType=a%00&artifactType=b"), types(&["b"])),
        ] {
            let found: Option<Vec<String>> = artifact_types(query);
            assert_eq!(found, expected, "{query:?}");
        }
    }
}
