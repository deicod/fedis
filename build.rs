//! Embed the built web client. Without `web/dist` Fedis compiles without it.
use std::{env, fs, path::Path};

fn main() {
    let dist = Path::new("web/dist");
    // Cargo would repeat every build while it watches a missing path.
    let watched = if dist.exists() {
        dist
    } else {
        Path::new("web")
    };
    println!("cargo::rerun-if-changed={}", watched.display());

    let mut files = String::new();
    if dist.join("index.html").is_file() {
        embed(dist, "", &mut files);
    }
    let table = Path::new(&env::var_os("OUT_DIR").unwrap()).join("web.rs");
    fs::write(table, format!("&[{files}]")).unwrap();
}

/// List the files below `dist` as `File` values for `src/web.rs`.
fn embed(dist: &Path, prefix: &str, files: &mut String) {
    let mut entries: Vec<_> = fs::read_dir(dist)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    entries.sort();
    for source in entries {
        let name = source.file_name().unwrap().to_str().unwrap();
        let path = format!("{prefix}/{name}");
        if source.is_dir() && path == "/assets" {
            embed(&source, &path, files);
            continue;
        }
        if name.ends_with(".br") {
            continue;
        }
        let media = match name.rsplit_once('.').map(|(_, extension)| extension) {
            Some("html") if path == "/index.html" => "text/html; charset=utf-8",
            Some("js") if prefix == "/assets" || path == "/worker.js" => {
                "text/javascript; charset=utf-8"
            }
            Some("webmanifest") => "application/manifest+json",
            Some("svg") => "image/svg+xml",
            Some("png") => "image/png",
            Some("css") if prefix == "/assets" => "text/css; charset=utf-8",
            Some("txt") if prefix == "/assets" => "text/plain; charset=utf-8",
            Some("woff2") if prefix == "/assets" => "font/woff2",
            _ => panic!("web/dist{path} needs an address and a content type in build.rs"),
        };
        let bytes = |file: &Path| {
            let file = fs::canonicalize(file).unwrap();
            format!("include_bytes!({:?})", file.to_str().unwrap())
        };
        let copy = source.with_file_name(format!("{name}.br"));
        let brotli = if copy.is_file() {
            format!("Some({})", bytes(&copy))
        } else {
            "None".into()
        };
        files.push_str(&format!(
            "File {{ path: {path:?}, media: {media:?}, plain: {}, brotli: {brotli} }},",
            bytes(&source)
        ));
    }
}
