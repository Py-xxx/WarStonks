//! Compares every case under a folder with its `expected.json`, as text.
use std::path::{Path, PathBuf};

use serde_json::Value;

pub fn check_cases(folder: &str, min_cases: usize, run: impl Fn(&Value) -> Value) {
    let dir: PathBuf = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join(folder);
    let mut cases: Vec<PathBuf> = std::fs::read_dir(&dir)
        .expect("fixtures folder")
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.join("input.json").is_file())
        .collect();
    cases.sort();
    assert!(cases.len() >= min_cases, "expected the golden cases, found {}", cases.len());
    let mut failures = Vec::new();
    for case in cases {
        let input: Value =
            serde_json::from_str(&std::fs::read_to_string(case.join("input.json")).unwrap()).unwrap();
        let actual = serde_json::to_string_pretty(&run(&input)).unwrap() + "\n";
        let expected = std::fs::read_to_string(case.join("expected.json")).unwrap_or_default();
        if actual != expected {
            let out = std::env::temp_dir().join(format!(
                "warstonks-core-{folder}-{}.actual.json",
                case.file_name().unwrap().to_string_lossy()
            ));
            std::fs::write(&out, &actual).unwrap();
            failures.push(format!("{} (actual written to {})", case.display(), out.display()));
        }
    }
    assert!(failures.is_empty(), "fixtures differ:\n{}", failures.join("\n"));
}
