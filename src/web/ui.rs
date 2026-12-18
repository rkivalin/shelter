//! What the configuration says the UI shows: `GET /api/v1/ui`.
//!
//! It answers `{"banner": "…"}` with the text that the UI shows at the top
//! of every page, or `{"banner": null}` where there is none. The UI shows
//! it to everyone, so it takes no credentials and doesn't look at those
//! that a request has, such as the cookie of a session that is over.

use axum::Json;
use axum::extract::State;
use serde::Serialize;

use crate::server::AppState;

/// What the UI shows, as a response has it.
#[derive(Serialize)]
pub struct Ui {
    banner: Option<String>,
}

/// Answers `GET /api/v1/ui`.
pub async fn read(State(state): State<AppState>) -> Json<Ui> {
    Json(Ui {
        banner: state.banner.as_deref().map(str::to_owned),
    })
}
