use std::{env, fs, path::PathBuf};

// Compile only Vite's output into the application. API-only builds retain a status page.
fn main() {
    println!("cargo:rerun-if-changed=web/dist");
    let dist = PathBuf::from("web/dist");
    let mut generated = String::new();
    if dist.join("index.html").is_file() {
        let index = dist.join("index.html").canonicalize().unwrap();
        generated.push_str(&format!("const INDEX: &str = include_str!({index:?});\n"));
    } else {
        generated.push_str("const INDEX: &str = \"<!doctype html><title>Golden Hour</title>Golden Hour API. Build the portal with npm run build in web, then rebuild Rust.\";\n");
    }
    generated.push_str(
        "fn bundle(name: &str) -> Option<(&'static str, &'static [u8])> { match name {\n",
    );
    if let Ok(files) = fs::read_dir(dist.join("assets")) {
        for asset in files {
            let file = asset.unwrap().path();
            let mime = match file.extension().and_then(|x| x.to_str()) {
                Some("js") => "text/javascript",
                Some("css") => "text/css",
                Some("woff2") => "font/woff2",
                Some("woff") => "font/woff",
                Some("svg") => "image/svg+xml",
                _ => continue,
            };
            generated.push_str(&format!(
                "{:?} => Some(({mime:?},include_bytes!({:?}))),\n",
                file.file_name().unwrap().to_string_lossy(),
                file.canonicalize().unwrap()
            ));
        }
    }
    generated.push_str("_ => None } }");
    fs::write(
        PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("portal_assets.rs"),
        generated,
    )
    .unwrap();
}
