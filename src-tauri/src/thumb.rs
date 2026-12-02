//! `thumb:` serves the list's thumbnails: `path`, `modified`, `len` and `size`.
//! The date and length are part of the address, so a cached image of a file
//! that has since changed is never shown.

use folderai_core::{thumbs, PathKey};
use std::collections::HashMap;
use tauri::http::{header, HeaderValue, Request, Response, StatusCode};

pub fn response(request: &Request<Vec<u8>>) -> Response<Vec<u8>> {
    let args: HashMap<String, String> = request
        .uri()
        .query()
        .map(|q| url::form_urlencoded::parse(q.as_bytes()).into_owned().collect())
        .unwrap_or_default();
    let number = |name: &str| args.get(name).and_then(|v| v.parse::<i64>().ok());
    let image = args.get("path").and_then(|p| PathKey::decode(p).ok()).and_then(|path| {
        let size = u32::try_from(number("size")?).ok()?;
        thumbs::load(&path.0, number("modified").unwrap_or(0), number("len").unwrap_or(0) as u64, size)
    });
    let mut response = Response::new(Vec::new());
    match image {
        Some(bmp) => {
            let headers = response.headers_mut();
            headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("image/bmp"));
            headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("max-age=3600"));
            *response.body_mut() = bmp.to_vec();
        }
        None => *response.status_mut() = StatusCode::NOT_FOUND,
    }
    response
}
