use camino::Utf8PathBuf;
use std::path::{Path, PathBuf};
use uniffi_bindgen::bindings::{generate, GenerateOptions, TargetLanguage};
#[cfg(target_os = "linux")]
const DYLIB: &str = "librustchat_lite_ffi.so";
#[cfg(target_os = "macos")]
const DYLIB: &str = "librustchat_lite_ffi.dylib";
#[cfg(windows)]
const DYLIB: &str = "rustchat_lite_ffi.dll";
fn walk(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = entry.path();
        if p.is_dir() {
            out.extend(walk(&p));
        } else {
            out.push(p);
        }
    }
    out
}
fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() != 2 || args[1].is_empty() {
        eprintln!("usage: generate_bindings <out_dir>");
        std::process::exit(2);
    }
    let exe = std::env::current_exe().unwrap();
    let profile_dir = exe.parent().unwrap().parent().unwrap();
    let lib = [
        profile_dir.join(DYLIB),
        profile_dir.join("deps").join(DYLIB),
    ]
    .into_iter()
    .find(|path| path.is_file())
    .unwrap_or_else(|| panic!("cdylib {DYLIB} missing (cargo build first) near {profile_dir:?}"));
    let out = Utf8PathBuf::from(args[1].clone());
    generate(GenerateOptions {
        languages: vec![TargetLanguage::Swift, TargetLanguage::Kotlin],
        source: Utf8PathBuf::from_path_buf(lib).unwrap(),
        out_dir: out.clone(),
        format: false,
        crate_filter: Some("rustchat_lite_ffi".to_string()),
        ..Default::default()
    })
    .expect("binding generation failed");
    for f in walk(out.as_std_path()) {
        println!("{}", f.display());
    }
}
