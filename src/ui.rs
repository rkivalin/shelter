//! The web UI: the static build of the app in `ui/`, which runs in the
//! browser and does everything through the JSON API.
//!
//! The UI has every path that no other route takes. A file of the build is
//! served as it is, and any other path gets the page of the app, which
//! tells from the path what to show. Only under `/_app/`, where the build
//! keeps its scripts and styles, a missing file is `404`: a page that asks
//! for a script of another version gets no HTML in its place.
//!
//! A release build of shelter has the UI in its binary, and can't be made
//! without it. A debug build reads the files of `ui/build` while it runs,
//! and says so on every page while there are none.

use std::borrow::Cow;

use axum::body::Body;
use axum::http::header::{
    ALLOW, CACHE_CONTROL, CONTENT_SECURITY_POLICY, CONTENT_TYPE, ETAG, IF_NONE_MATCH,
    REFERRER_POLICY, X_CONTENT_TYPE_OPTIONS,
};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use rust_embed::RustEmbed;

use crate::metrics;

#[derive(RustEmbed)]
#[folder = "ui/build"]
#[cfg_attr(debug_assertions, allow_missing = true)]
struct Build;

/// The page of the app.
const PAGE: &str = "index.html";

/// Where the build keeps the files that the page loads.
const ASSETS: &str = "_app/";

/// Where the build keeps the files whose names change with their content.
const IMMUTABLE: &str = "_app/immutable/";

/// Answers a request that no other route takes, as the fallback of the
/// router: a `GET` or a `HEAD` with a file of the UI or its page, and any
/// other method with `405`. The answer is counted as one for `/{*path}`.
pub async fn serve(method: Method, uri: Uri, headers: HeaderMap) -> Response {
    let mut response = match method {
        Method::GET | Method::HEAD => respond(&Embedded, uri.path(), &headers),
        _ => {
            let allow = [(ALLOW, HeaderValue::from_static("GET, HEAD"))];
            let refused = text(
                StatusCode::METHOD_NOT_ALLOWED,
                "the UI takes GET and HEAD only\n",
            );
            (allow, refused).into_response()
        }
    };
    if method == Method::HEAD {
        *response.body_mut() = Body::empty();
    }
    response
        .extensions_mut()
        .insert(metrics::Endpoint("/{*path}"));
    response
}

/// A file of the build.
struct File {
    data: Cow<'static, [u8]>,
    sha256: [u8; 32],
}

/// Where the files of the build are found.
trait Files {
    /// The file at `path`, relative to the root of the build.
    fn get(&self, path: &str) -> Option<File>;
}

/// The build that shelter was made with.
struct Embedded;

impl Files for Embedded {
    fn get(&self, path: &str) -> Option<File> {
        let file = Build::get(path)?;
        Some(File {
            sha256: file.metadata.sha256_hash(),
            data: file.data,
        })
    }
}

/// The answer to a request for `path` from the files of `files`.
///
/// What a file is served with depends on where it is: one that the page
/// loads with a name of its content's is kept by browsers for a year, and
/// any other is asked for again each time, which costs a `304` when the
/// browser has it already.
fn respond(files: &impl Files, path: &str, request: &HeaderMap) -> Response {
    let path = path.strip_prefix('/').unwrap_or(path);
    let path = match path {
        "" => PAGE,
        path => path,
    };
    let found = is_plain(path).then(|| files.get(path)).flatten();
    let (path, file) = match found {
        Some(file) => (path, file),
        None if path.starts_with(ASSETS) => {
            return text(StatusCode::NOT_FOUND, "the UI has no such file\n");
        }
        None => match files.get(PAGE) {
            Some(page) => (PAGE, page),
            None => return text(StatusCode::NOT_FOUND, NOT_BUILT),
        },
    };

    let mut headers = guarded();
    let cache = match path.starts_with(IMMUTABLE) {
        true => "public, max-age=31536000, immutable",
        false => "no-cache",
    };
    headers.insert(CACHE_CONTROL, HeaderValue::from_static(cache));
    let tag = etag(&file.sha256);
    headers.insert(ETAG, tag.clone());
    if matches(request, &tag) {
        return (StatusCode::NOT_MODIFIED, headers).into_response();
    }
    headers.insert(CONTENT_TYPE, HeaderValue::from_static(content_type(path)));
    (headers, file.data).into_response()
}

const NOT_BUILT: &str = "This shelter was built without its UI. Build the UI with \
                         `npm ci && npm run build` in `ui/`, and the page is here.\n";

/// Whether `path` can be the path of a file of the build: it has no empty
/// segment, no segment that leads elsewhere and nothing else that a file
/// system takes for more than a name.
fn is_plain(path: &str) -> bool {
    !path.contains(['\\', '\0'])
        && path
            .split('/')
            .all(|segment| !matches!(segment, "" | "." | ".."))
}

/// The headers of every answer of the UI. No other site may show it in a
/// frame, and a browser takes a file for nothing but its type.
fn guarded() -> HeaderMap {
    let mut headers = HeaderMap::new();
    let headers_of = [
        (CONTENT_SECURITY_POLICY, "frame-ancestors 'none'"),
        (X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (REFERRER_POLICY, "same-origin"),
    ];
    for (name, value) in headers_of {
        headers.insert(name, HeaderValue::from_static(value));
    }
    headers
}

fn text(status: StatusCode, message: &'static str) -> Response {
    let mut headers = guarded();
    let plain = HeaderValue::from_static("text/plain; charset=utf-8");
    headers.insert(CONTENT_TYPE, plain);
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    (status, headers, message).into_response()
}

/// The entity tag of a file with the SHA-256 hash `sha256`.
fn etag(sha256: &[u8; 32]) -> HeaderValue {
    let hex: String = sha256.iter().map(|byte| format!("{byte:02x}")).collect();
    HeaderValue::try_from(format!("\"{hex}\"")).expect("hex digits make a header value")
}

/// Whether the `If-None-Match` header of `request` names the entity tag
/// `tag`, or any tag at all.
fn matches(request: &HeaderMap, tag: &HeaderValue) -> bool {
    let tag = tag.as_bytes();
    request.get_all(IF_NONE_MATCH).iter().any(|value| {
        value.as_bytes().split(|&byte| byte == b',').any(|named| {
            let named = named.trim_ascii();
            let named = named.strip_prefix(b"W/").unwrap_or(named);
            named == b"*" || named == tag
        })
    })
}

/// The media type of a file of the build, as the extension of its `path`
/// says.
fn content_type(path: &str) -> &'static str {
    let extension = path.rsplit_once('.').map(|(_, extension)| extension);
    match extension {
        Some("html") => "text/html; charset=utf-8",
        Some("js") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json") => "application/json",
        Some("txt") => "text/plain; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("ico") => "image/x-icon",
        Some("woff2") => "font/woff2",
        Some("webmanifest") => "application/manifest+json",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use axum::body::to_bytes;
    use sha2::{Digest, Sha256};

    use super::*;

    struct Fake(HashMap<&'static str, &'static str>);

    impl Files for Fake {
        fn get(&self, path: &str) -> Option<File> {
            let data = self.0.get(path)?.as_bytes();
            Some(File {
                data: Cow::Borrowed(data),
                sha256: Sha256::digest(data).into(),
            })
        }
    }

    fn built() -> Fake {
        Fake(HashMap::from([
            ("index.html", "<!doctype html>"),
            ("robots.txt", "User-agent: *"),
            ("_app/version.json", r#"{"version":"1"}"#),
            ("_app/immutable/entry/start.abc.js", "export {}"),
            ("_app/immutable/assets/0.def.css", "body{}"),
        ]))
    }

    async fn get(files: &impl Files, path: &str, request: &HeaderMap) -> (Response, String) {
        let response = respond(files, path, request);
        let (parts, body) = response.into_parts();
        let body = to_bytes(body, usize::MAX).await.unwrap();
        let body = String::from_utf8(body.to_vec()).unwrap();
        (Response::from_parts(parts, axum::body::Body::empty()), body)
    }

    #[tokio::test]
    async fn serves_a_file_of_the_build_with_its_type() {
        let none = HeaderMap::new();
        for (path, content_type, body) in [
            ("/robots.txt", "text/plain; charset=utf-8", "User-agent: *"),
            (
                "/_app/version.json",
                "application/json",
                r#"{"version":"1"}"#,
            ),
            (
                "/_app/immutable/entry/start.abc.js",
                "text/javascript; charset=utf-8",
                "export {}",
            ),
            (
                "/_app/immutable/assets/0.def.css",
                "text/css; charset=utf-8",
                "body{}",
            ),
        ] {
            let (response, text) = get(&built(), path, &none).await;
            assert_eq!(response.status(), StatusCode::OK, "{path}");
            assert_eq!(response.headers()[CONTENT_TYPE], content_type, "{path}");
            assert_eq!(text, body, "{path}");
        }
    }

    #[tokio::test]
    async fn serves_the_page_for_every_path_that_is_no_file() {
        let none = HeaderMap::new();
        for path in [
            "/",
            "/index.html",
            "/repositories/library/app",
            "/repositories/library/app/-/manifests/sha256:0123",
            "/sign-in",
            "/robots.txt/more",
            "/a//b",
            "/../index.html",
            "/_app",
        ] {
            let (response, text) = get(&built(), path, &none).await;
            assert_eq!(response.status(), StatusCode::OK, "{path}");
            assert_eq!(
                response.headers()[CONTENT_TYPE],
                "text/html; charset=utf-8",
                "{path}"
            );
            assert_eq!(text, "<!doctype html>", "{path}");
        }
    }

    #[tokio::test]
    async fn has_no_page_in_place_of_a_missing_asset() {
        let none = HeaderMap::new();
        for path in ["/_app/immutable/entry/start.old.js", "/_app/missing.json"] {
            let (response, _) = get(&built(), path, &none).await;
            assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path}");
            assert_eq!(
                response.headers()[CONTENT_TYPE],
                "text/plain; charset=utf-8"
            );
        }
    }

    #[tokio::test]
    async fn says_that_it_has_no_ui_when_it_was_built_without_one() {
        let (response, text) = get(&Fake(HashMap::new()), "/", &HeaderMap::new()).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert_eq!(text, NOT_BUILT);
    }

    #[tokio::test]
    async fn lets_browsers_keep_what_never_changes() {
        let none = HeaderMap::new();
        let (response, _) = get(&built(), "/_app/immutable/entry/start.abc.js", &none).await;
        assert_eq!(
            response.headers()[CACHE_CONTROL],
            "public, max-age=31536000, immutable"
        );
        for path in [
            "/",
            "/repositories/app",
            "/_app/version.json",
            "/robots.txt",
        ] {
            let (response, _) = get(&built(), path, &none).await;
            assert_eq!(response.headers()[CACHE_CONTROL], "no-cache", "{path}");
        }
    }

    #[tokio::test]
    async fn answers_a_browser_that_has_the_file_with_304() {
        let none = HeaderMap::new();
        let (response, _) = get(&built(), "/", &none).await;
        let tag = response.headers()[ETAG].clone();
        let hash = hex(&Sha256::digest("<!doctype html>"));
        assert_eq!(tag, format!("\"{hash}\""));

        for named in [
            tag.to_str().unwrap().to_owned(),
            format!("W/{}", tag.to_str().unwrap()),
            format!("\"other\", {}", tag.to_str().unwrap()),
            "*".to_owned(),
        ] {
            let mut request = HeaderMap::new();
            request.insert(IF_NONE_MATCH, HeaderValue::try_from(&named).unwrap());
            let (response, text) = get(&built(), "/repositories/app", &request).await;
            assert_eq!(response.status(), StatusCode::NOT_MODIFIED, "{named}");
            assert_eq!(response.headers()[ETAG], tag);
            assert_eq!(text, "");
        }

        let mut request = HeaderMap::new();
        request.insert(IF_NONE_MATCH, HeaderValue::from_static("\"other\""));
        let (response, _) = get(&built(), "/", &request).await;
        assert_eq!(response.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn keeps_other_sites_from_framing_the_ui() {
        let none = HeaderMap::new();
        for path in ["/", "/_app/immutable/entry/start.abc.js", "/_app/missing"] {
            let (response, _) = get(&built(), path, &none).await;
            let headers = response.headers();
            assert_eq!(
                headers[CONTENT_SECURITY_POLICY], "frame-ancestors 'none'",
                "{path}"
            );
            assert_eq!(headers[X_CONTENT_TYPE_OPTIONS], "nosniff", "{path}");
            assert_eq!(headers[REFERRER_POLICY], "same-origin", "{path}");
        }
    }

    #[test]
    fn takes_only_plain_paths_for_files() {
        for path in ["index.html", "_app/immutable/a.js", "robots.txt"] {
            assert!(is_plain(path), "{path}");
        }
        for path in [
            "",
            "a//b",
            "../secret",
            "a/./b",
            "a/..",
            "a\\b",
            "a\0b",
            "a/",
        ] {
            assert!(!is_plain(path), "{path:?}");
        }
    }

    fn hex(hash: &[u8]) -> String {
        hash.iter().map(|byte| format!("{byte:02x}")).collect()
    }
}
