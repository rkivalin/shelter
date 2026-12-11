//! Referrers: the list of the manifests that name a subject, its filter
//! and its pages.

use reqwest::header::CONTENT_TYPE;
use reqwest::{Response, StatusCode};
use serde_json::{Value, json};
use sqlx::PgPool;
use url::form_urlencoded;

use crate::common::{
    OCI_CONFIG, OCI_INDEX, OCI_MANIFEST, TestServer, absent, content, descriptor, failure,
    image_in, index, next_page, push, put, sha256, sha512, sweep, with,
};

const REPO: &str = "library/app";
const OTHER: &str = "library/other";

const SBOM: &str = "application/vnd.example.sbom";
const SIGNATURE: &str = "application/vnd.example.signature";

const MAX_SIZE: usize = 4 * 1024 * 1024;

async fn get(server: &TestServer, path: &str) -> Response {
    let url = format!("{}{path}", server.url);
    server.client().get(url).send().await.unwrap()
}

/// A page of a list of referrers.
#[derive(Debug, PartialEq)]
struct Page {
    manifests: Vec<Value>,
    /// The filters that the registry says it applied.
    filters: Option<String>,
    /// The path of the page that the registry says comes next.
    next: Option<String>,
}

/// The page of referrers that the registry serves at `path`.
async fn page(server: &TestServer, path: &str) -> Page {
    let response = get(server, path).await;
    assert_eq!(response.status(), StatusCode::OK, "{path}");
    assert_eq!(response.headers()[CONTENT_TYPE], OCI_INDEX);
    let filters = response.headers().get("oci-filters-applied");
    let filters = filters.map(|filters| filters.to_str().unwrap().to_owned());
    let next = next_page(&response);
    let body = response.bytes().await.unwrap();
    assert!(body.len() <= MAX_SIZE, "{path}");
    let mut index: Value = serde_json::from_slice(&body).unwrap();
    let manifests = index["manifests"].take();
    assert_eq!(
        index,
        json!({"schemaVersion": 2, "mediaType": OCI_INDEX, "manifests": null})
    );
    Page {
        manifests: serde_json::from_value(manifests).unwrap(),
        filters,
        next,
    }
}

/// The referrers that the registry lists for `subject` in repository
/// `repo`, with no filter and on one page.
async fn referrers(server: &TestServer, repo: &str, subject: &str) -> Vec<Value> {
    let page = page(server, &format!("/v2/{repo}/referrers/{subject}")).await;
    assert_eq!((&page.filters, &page.next), (&None, &None));
    page.manifests
}

/// The path of the referrers of `subject` in [`REPO`] that have one of the
/// artifact types.
fn filtered(subject: &str, types: &[&str]) -> String {
    let types = types.iter().map(|kind| ("artifactType", kind));
    let query = form_urlencoded::Serializer::new(String::new())
        .extend_pairs(types)
        .finish();
    format!("/v2/{REPO}/referrers/{subject}?{query}")
}

/// `manifest` as one that refers to `subject`.
fn referring(manifest: &[u8], subject: &[u8]) -> Vec<u8> {
    with(manifest, "subject", descriptor(subject))
}

/// The descriptor that a list of referrers has for `manifest`.
fn listed(manifest: &[u8], artifact_type: Option<&str>, annotations: Option<Value>) -> Value {
    let mut listed = descriptor(manifest);
    if let Some(artifact_type) = artifact_type {
        listed["artifactType"] = json!(artifact_type);
    }
    if let Some(annotations) = annotations {
        listed["annotations"] = annotations;
    }
    listed
}

fn sorted<const N: usize>(mut descriptors: [Value; N]) -> Vec<Value> {
    descriptors.sort_by_key(|descriptor| descriptor["digest"].as_str().unwrap().to_owned());
    descriptors.to_vec()
}

#[sqlx::test(migrations = false)]
async fn lists_the_manifests_that_name_a_subject(db: PgPool) {
    let server = TestServer::start(&db).await;
    let subject = image_in(&server, REPO, 1).await;
    let subject_digest = push(&server, REPO, "image", &subject).await;

    let plain = referring(&image_in(&server, REPO, 2).await, &subject);
    let plain_digest = push(&server, REPO, &sha256(&plain), &plain).await;

    let sbom_notes = json!({
        "org.opencontainers.image.created": "2026-01-01T00:00:00Z",
        "org.example.format": "spdx \"2.3\" \u{e9}\n",
    });
    let sbom = referring(&image_in(&server, REPO, 3).await, &subject);
    let sbom = with(&sbom, "artifactType", json!(SBOM));
    let sbom = with(&sbom, "annotations", sbom_notes.clone());
    let sbom_digest = push(&server, REPO, "sbom", &sbom).await;

    let signature_notes = json!({"org.example.signer": "release"});
    let signature = referring(&index(&[&subject]), &subject);
    let signature = with(&signature, "artifactType", json!(SIGNATURE));
    let signature = with(&signature, "annotations", signature_notes.clone());
    push(&server, REPO, &sha256(&signature), &signature).await;

    let untyped = referring(&index(&[]), &subject);
    push(&server, REPO, &sha256(&untyped), &untyped).await;

    let nested = referring(&image_in(&server, REPO, 4).await, &plain);
    push(&server, REPO, &sha256(&nested), &nested).await;

    let elsewhere = referring(&image_in(&server, OTHER, 5).await, &subject);
    push(&server, OTHER, &sha256(&elsewhere), &elsewhere).await;

    let unrelated = image_in(&server, REPO, 6).await;
    push(&server, REPO, "unrelated", &unrelated).await;

    assert_eq!(
        referrers(&server, REPO, &subject_digest).await,
        sorted([
            listed(&plain, Some(OCI_CONFIG), None),
            listed(&sbom, Some(SBOM), Some(sbom_notes.clone())),
            listed(&signature, Some(SIGNATURE), Some(signature_notes.clone())),
            listed(&untyped, None, None),
        ])
    );
    assert_eq!(
        referrers(&server, REPO, &plain_digest).await,
        [listed(&nested, Some(OCI_CONFIG), None)]
    );
    assert_eq!(
        referrers(&server, OTHER, &subject_digest).await,
        [listed(&elsewhere, Some(OCI_CONFIG), None)]
    );
    assert!(referrers(&server, REPO, &sbom_digest).await.is_empty());

    let url = format!("{}/v2/{REPO}/referrers/{subject_digest}", server.url);
    let response = server.client().head(url).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[CONTENT_TYPE], OCI_INDEX);
    assert_eq!(response.text().await.unwrap(), "");

    let url = format!("{}/v2/{REPO}/manifests/sbom", server.url);
    let response = server.client().delete(url).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    assert_eq!(referrers(&server, REPO, &subject_digest).await.len(), 4);

    let url = format!("{}/v2/{REPO}/manifests/{sbom_digest}", server.url);
    let response = server.client().delete(url).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    assert_eq!(
        referrers(&server, REPO, &subject_digest).await,
        sorted([
            listed(&plain, Some(OCI_CONFIG), None),
            listed(&signature, Some(SIGNATURE), Some(signature_notes)),
            listed(&untyped, None, None),
        ])
    );

    let url = format!("{}/v2/{REPO}/manifests/{subject_digest}", server.url);
    let response = server.client().delete(url).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    assert_eq!(referrers(&server, REPO, &subject_digest).await.len(), 3);

    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn lists_the_referrers_of_a_subject_that_the_repository_does_not_have(db: PgPool) {
    let server = TestServer::start(&db).await;
    let missing = absent(OCI_MANIFEST, 99);
    let early = with(
        &image_in(&server, REPO, 1).await,
        "subject",
        missing.clone(),
    );
    push(&server, REPO, "early", &early).await;

    let large = content(7, 1000);
    let other_algorithm =
        json!({"mediaType": OCI_MANIFEST, "digest": sha512(&large), "size": 1000});
    let long = with(
        &image_in(&server, REPO, 2).await,
        "subject",
        other_algorithm,
    );
    let long_digest = sha512(&long);
    let response = put(&server, REPO, &long_digest, &long).await;
    assert_eq!(response.status(), StatusCode::CREATED);

    assert_eq!(
        referrers(&server, REPO, missing["digest"].as_str().unwrap()).await,
        [listed(&early, Some(OCI_CONFIG), None)]
    );
    let mut by_sha512 = listed(&long, Some(OCI_CONFIG), None);
    by_sha512["digest"] = json!(long_digest);
    assert_eq!(referrers(&server, REPO, &sha512(&large)).await, [by_sha512]);

    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn has_an_empty_list_where_nothing_names_the_subject(db: PgPool) {
    let server = TestServer::start(&db).await;
    let subject = sha256(b"subject");
    let empty = r#"{"schemaVersion":2,"mediaType":"application/vnd.oci.image.index.v1+json","manifests":[]}"#;

    let response = get(&server, &format!("/v2/{REPO}/referrers/{subject}")).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[CONTENT_TYPE], OCI_INDEX);
    assert!(!response.headers().contains_key("oci-filters-applied"));
    assert_eq!(response.text().await.unwrap(), empty);

    let manifest = image_in(&server, REPO, 1).await;
    let digest = push(&server, REPO, "latest", &manifest).await;
    for subject in [&subject, &digest, &sha512(b"subject")] {
        assert!(referrers(&server, REPO, subject).await.is_empty());
    }

    let filtered = page(&server, &filtered(&digest, &[SBOM])).await;
    assert!(filtered.manifests.is_empty());
    assert_eq!(filtered.filters.as_deref(), Some("artifactType"));
    assert_eq!(filtered.next, None);

    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn filters_the_referrers_by_their_artifact_type(db: PgPool) {
    let server = TestServer::start(&db).await;
    let subject = image_in(&server, REPO, 1).await;
    let subject_digest = push(&server, REPO, "image", &subject).await;
    let odd_type = "application/vnd.example+json; v=\"1\" & more";

    let mut pushed = Vec::new();
    for (seed, artifact_type) in [
        (2, None),
        (3, Some(SBOM)),
        (4, Some(SBOM)),
        (5, Some(odd_type)),
    ] {
        let mut referrer = referring(&image_in(&server, REPO, seed).await, &subject);
        if let Some(artifact_type) = artifact_type {
            referrer = with(&referrer, "artifactType", json!(artifact_type));
        }
        push(&server, REPO, &sha256(&referrer), &referrer).await;
        pushed.push(listed(&referrer, artifact_type.or(Some(OCI_CONFIG)), None));
    }
    let signature = referring(&index(&[&subject]), &subject);
    let signature = with(&signature, "artifactType", json!(SIGNATURE));
    push(&server, REPO, &sha256(&signature), &signature).await;
    let signature = listed(&signature, Some(SIGNATURE), None);
    let untyped = referring(&index(&[]), &subject);
    push(&server, REPO, &sha256(&untyped), &untyped).await;
    let untyped = listed(&untyped, None, None);
    let [plain, sbom, other_sbom, odd] = <[Value; 4]>::try_from(pushed).unwrap();

    let everything = sorted([
        plain.clone(),
        sbom.clone(),
        other_sbom.clone(),
        odd.clone(),
        signature.clone(),
        untyped,
    ]);
    assert_eq!(referrers(&server, REPO, &subject_digest).await, everything);

    for (types, expected) in [
        (
            &[SBOM][..],
            sorted([sbom.clone(), other_sbom.clone()]).to_vec(),
        ),
        (&[SIGNATURE], vec![signature.clone()]),
        (&[OCI_CONFIG], vec![plain.clone()]),
        (&[odd_type], vec![odd.clone()]),
        (
            &[SIGNATURE, SBOM, "application/vnd.example.none"],
            sorted([sbom.clone(), other_sbom.clone(), signature.clone()]).to_vec(),
        ),
        (&["", SIGNATURE], vec![signature.clone()]),
        (&["application/vnd.example.none"], vec![]),
        (&["application/vnd.example.SBOM"], vec![]),
        (&["application/vnd.example.sbom\0"], vec![]),
        (&["%"], vec![]),
    ] {
        let page = page(&server, &filtered(&subject_digest, types)).await;
        assert_eq!(page.manifests, expected, "{types:?}");
        assert_eq!(page.filters.as_deref(), Some("artifactType"), "{types:?}");
        assert_eq!(page.next, None);
    }

    for query in ["?artifactType=", "?artifacttype=x", "?n=1", "?last="] {
        let path = format!("/v2/{REPO}/referrers/{subject_digest}{query}");
        let page = page(&server, &path).await;
        assert_eq!(page.manifests, everything, "{query}");
        assert_eq!((page.filters, page.next), (None, None), "{query}");
    }

    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn serves_the_referrers_in_pages_no_larger_than_a_manifest(db: PgPool) {
    let server = TestServer::start(&db).await;
    let subject = image_in(&server, REPO, 1).await;
    let subject_digest = push(&server, REPO, "image", &subject).await;

    let mut pushed = Vec::new();
    for seed in 2..7 {
        let notes = json!({"org.example.report": "r".repeat(1_200_000), "org.example.seed": seed.to_string()});
        let referrer = referring(&image_in(&server, REPO, seed).await, &subject);
        let referrer = with(&referrer, "annotations", notes.clone());
        let artifact_type = if seed % 2 == 0 { SBOM } else { SIGNATURE };
        let referrer = with(&referrer, "artifactType", json!(artifact_type));
        push(&server, REPO, &sha256(&referrer), &referrer).await;
        pushed.push(listed(&referrer, Some(artifact_type), Some(notes)));
    }
    pushed.sort_by_key(|descriptor| descriptor["digest"].as_str().unwrap().to_owned());
    let digest_of = |descriptor: &Value| descriptor["digest"].as_str().unwrap().replace(':', "%3A");

    let path = format!("/v2/{REPO}/referrers/{subject_digest}");
    let first = page(&server, &path).await;
    assert_eq!(first.manifests, pushed[..3]);
    assert_eq!(first.filters, None);
    let next = format!("{path}?last={}", digest_of(&pushed[2]));
    assert_eq!(first.next.as_deref(), Some(next.as_str()));
    let second = page(&server, &next).await;
    assert_eq!(second.manifests, pushed[3..]);
    assert_eq!((second.filters, second.next), (None, None));

    let sboms: Vec<Value> = pushed
        .iter()
        .filter(|descriptor| descriptor["artifactType"] == SBOM)
        .cloned()
        .collect();
    assert_eq!(sboms.len(), 3);
    let after = digest_of(&sboms[0]);
    let path = format!("{}&last={after}", filtered(&subject_digest, &[SBOM]));
    let rest = page(&server, &path).await;
    assert_eq!(rest.manifests, sboms[1..]);
    assert_eq!(rest.filters.as_deref(), Some("artifactType"));
    assert_eq!(rest.next, None);

    let large = json!({"org.example.report": "r".repeat(3_000_000)});
    let referrer = referring(&image_in(&server, REPO, 8).await, &subject);
    let referrer = with(&referrer, "annotations", large);
    let referrer = with(&referrer, "artifactType", json!(SBOM));
    let large_digest = push(&server, REPO, &sha256(&referrer), &referrer).await;
    let mut seen = Vec::new();
    let mut pages = 0;
    let mut next = Some(filtered(&subject_digest, &[SBOM]));
    while let Some(path) = next {
        let page = page(&server, &path).await;
        assert_eq!(page.filters.as_deref(), Some("artifactType"));
        if let Some(next) = &page.next {
            assert!(
                next.starts_with(&filtered(&subject_digest, &[SBOM])),
                "{next}"
            );
        }
        seen.extend(page.manifests);
        pages += 1;
        next = page.next;
    }
    let digests: Vec<&str> = seen
        .iter()
        .map(|descriptor| descriptor["digest"].as_str().unwrap())
        .collect();
    assert!(digests.is_sorted());
    assert_eq!(digests.len(), 4);
    assert!(digests.contains(&large_digest.as_str()));
    assert!((2..=3).contains(&pages), "{pages}");

    let last = sha256(b"no manifest").replace(':', "%3A");
    let path = format!("/v2/{REPO}/referrers/{subject_digest}?last={last}");
    let from_there = page(&server, &path).await;
    assert!(from_there.manifests.len() <= 3);

    for last in ["latest", "sha256:0123", "sha256%3A"] {
        let path = format!("/v2/{REPO}/referrers/{subject_digest}?last={last}");
        let response = get(&server, &path).await;
        assert_eq!(
            failure(response).await,
            (StatusCode::BAD_REQUEST, "DIGEST_INVALID".to_owned()),
            "{last}"
        );
    }

    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn leaves_out_annotations_that_are_not_strings(db: PgPool) {
    let server = TestServer::start(&db).await;
    let subject = image_in(&server, REPO, 1).await;
    let subject_digest = push(&server, REPO, "image", &subject).await;

    let mut expected = Vec::new();
    for (seed, notes) in [
        (2, json!({"org.example.count": 3})),
        (3, json!(["org.example.key"])),
        (4, json!(null)),
        (5, json!({})),
    ] {
        let referrer = referring(&image_in(&server, REPO, seed).await, &subject);
        let referrer = with(&referrer, "annotations", notes.clone());
        push(&server, REPO, &sha256(&referrer), &referrer).await;
        let notes = (notes == json!({})).then_some(notes);
        expected.push(listed(&referrer, Some(OCI_CONFIG), notes));
    }
    expected.sort_by_key(|descriptor| descriptor["digest"].as_str().unwrap().to_owned());
    assert_eq!(referrers(&server, REPO, &subject_digest).await, expected);

    sweep(&db).await;
}
