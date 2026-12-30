use camino::Utf8PathBuf;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use uniffi_bindgen::bindings::{generate, GenerateOptions, TargetLanguage};
#[cfg(target_os = "linux")]
const DYLIB: &str = "librustchat_lite_ffi.so";
#[cfg(target_os = "macos")]
const DYLIB: &str = "librustchat_lite_ffi.dylib";
#[cfg(windows)]
const DYLIB: &str = "rustchat_lite_ffi.dll";
struct TempDirs(Vec<PathBuf>);
impl Drop for TempDirs {
    fn drop(&mut self) {
        let _ = self.0.iter().map(fs::remove_dir_all).collect::<Vec<_>>();
    }
}
fn collect(root: &Path, dir: &Path, files: &mut Vec<(String, Vec<u8>)>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            collect(root, &path, files);
        } else {
            let rel = path
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .into_owned();
            files.push((rel, fs::read(&path).unwrap()));
        }
    }
}

fn find_cdylib(exe: &Path) -> Option<PathBuf> {
    let mut dir = exe.parent()?;
    loop {
        let adjacent = dir.join(DYLIB);
        if adjacent.is_file() {
            return Some(adjacent);
        }
        let deps = dir.join("deps").join(DYLIB);
        if deps.is_file() {
            return Some(deps);
        }
        dir = dir.parent()?;
    }
}

#[test]
fn swift_and_kotlin_bindings_are_reproducible_and_complete() {
    let exe = std::env::current_exe().unwrap();
    let lib = find_cdylib(&exe)
        .unwrap_or_else(|| panic!("built cdylib {DYLIB} not found near test executable {exe:?}"));
    static COUNTER: AtomicUsize = AtomicUsize::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let base = std::env::temp_dir().join(format!("rc-lite-g1a-bind-{}-{n}", std::process::id()));
    let (d0, d1) = (base.join("run0"), base.join("run1"));
    let _cleanup = TempDirs(vec![base.clone()]);
    let mut runs = Vec::new();
    for out in [&d0, &d1] {
        generate(GenerateOptions {
            languages: vec![TargetLanguage::Swift, TargetLanguage::Kotlin],
            source: Utf8PathBuf::from_path_buf(lib.clone()).unwrap(),
            out_dir: Utf8PathBuf::from_path_buf(out.clone()).unwrap(),
            format: false,
            crate_filter: Some("rustchat_lite_ffi".to_string()),
            ..Default::default()
        })
        .expect("binding generation failed");
        let mut files = Vec::new();
        collect(out, out, &mut files);
        files.sort_by(|a, b| a.0.cmp(&b.0));
        runs.push(files);
    }
    assert!(!runs[0].is_empty() && runs[0] == runs[1]);
    for ext in [".kt", ".swift"] {
        let (_, bytes) = runs[0].iter().find(|(p, _)| p.ends_with(ext)).unwrap();
        assert!(bytes.len() > 1024, "{ext} smaller than 1 KiB");
        let text = std::str::from_utf8(bytes).unwrap();
        assert!(text.contains("LiteUserRecord"));
        assert!(text.contains("PostDraftRecord"));
        assert!(text.contains("parseUser"));
        for symbol in [
            "ThreadPostsPageRecord",
            "parseThreadPostsPage",
            "buildReplyBody",
            "SearchPostsPageRecord",
            "parseSearchPostsPage",
            "ReactionRecord",
            "removeReactionPath",
            "buildStatusBody",
            "mergeProfileNotifyProps",
            "buildProfileNotifyPropsPatch",
            "mergeChannelNotifyProps",
            "ValidatedAttachmentRecord",
            "validateAttachment",
            "parseFileUploadResponse",
            "previewDecodePlan",
            "filePreviewPolicy",
            "AdvancedCapabilityFlagsRecord",
            "parseAdvancedCapabilities",
            "isUnsupportedApiError",
        ] {
            assert!(text.contains(symbol), "{ext} missing {symbol}");
        }
    }
}
