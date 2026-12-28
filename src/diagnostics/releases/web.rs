use axum::{Router, http::StatusCode, response::IntoResponse};
use std::path::Path;

/// Only Vite's flat, content-hashed assets are public, never arbitrary files in the install.
pub(super) fn vite_asset(name: &str) -> bool {
    let Some((stem, extension)) = name.rsplit_once('.') else {
        return false;
    };
    matches!(extension, "js" | "css" | "woff2" | "svg" | "png" | "webp")
        && stem.len() > 9
        && stem.as_bytes()[stem.len() - 9] == b'-'
        && stem
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

pub(super) fn validate_web(root: &Path) -> std::io::Result<String> {
    use std::{
        fs,
        io::{Error, ErrorKind},
    };
    let invalid = || Error::new(ErrorKind::InvalidData, "incomplete or unsafe web bundle");
    let index = root.join("index.html");
    let assets = root.join("assets");
    for path in [root, assets.as_path()] {
        if !fs::symlink_metadata(path)?.is_dir() {
            return Err(invalid());
        }
    }
    let metadata = fs::symlink_metadata(&index)?;
    if !metadata.is_file() || metadata.len() > 1024 * 1024 {
        return Err(invalid());
    }
    for entry in fs::read_dir(&assets)? {
        if !entry?.file_type()?.is_file() {
            return Err(invalid());
        }
    }
    let html = fs::read_to_string(&index)?;
    let mut script = false;
    let mut style = false;
    for name in html
        .split(['"', '\''])
        .filter_map(|part| part.strip_prefix("/assets/"))
    {
        if !vite_asset(name) || fs::File::open(assets.join(name))?.metadata()?.len() == 0 {
            return Err(invalid());
        }
        script |= name.ends_with(".js");
        style |= name.ends_with(".css");
    }
    if !script || !style {
        return Err(invalid());
    }

    Ok(html)
}

pub fn with_web_ui(
    app: Router,
    bound: std::net::SocketAddr,
    root: &std::path::Path,
    base: &str,
) -> std::io::Result<Router> {
    use axum::{
        extract::Request,
        http::{HeaderValue, header::CACHE_CONTROL},
        middleware::{self, Next},
    };
    use tower_http::{compression::CompressionLayer, services::ServeDir};

    if !bound.ip().is_loopback() {
        return Ok(app);
    }
    let html = validate_web(root)?;
    let assets = root.join("assets");
    let mut marker = String::from(r#"<meta name="hrrdarr-auth" content="required">"#);
    let html = if base.is_empty() {
        html
    } else {
        marker.push_str(&format!(r#"<meta name="hrrdarr-base" content="{base}">"#));
        html.replace("/assets/", &format!("{base}/assets/"))
    };
    let html = if html.contains("<head>") {
        html.replacen("<head>", &format!("<head>{marker}"), 1)
    } else {
        format!("{marker}{html}")
    };
    let index = axum::routing::get(move || async move { axum::response::Html(html) });
    let ui = Router::new()
        .route("/", index.clone())
        .route("/index.html", index)
        .nest_service(
            "/assets",
            ServeDir::new(assets).append_index_html_on_directories(false),
        )
        .layer(middleware::from_fn(|req: Request, next: Next| async move {
            let cache = match req.uri().path() {
                "/" | "/index.html" => "no-cache",
                path if path.strip_prefix("/assets/").is_some_and(vite_asset) => {
                    "public, max-age=31536000, immutable"
                }
                _ => return StatusCode::NOT_FOUND.into_response(),
            };
            let mut response = next.run(req).await;
            if response.status().is_success() || response.status() == StatusCode::NOT_MODIFIED {
                response
                    .headers_mut()
                    .insert(CACHE_CONTROL, HeaderValue::from_static(cache));
            }
            response
        }))
        // Bundle files only. API replies mix secrets with caller-chosen text, which compression
        // would let an observer measure.
        .layer(CompressionLayer::new());
    Ok(app.merge(ui))
}
