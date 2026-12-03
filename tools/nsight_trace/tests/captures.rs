//! 使用本机捕获和旧 Python 工具的冻结结果做迁移回归；不在仓库分发 NVIDIA 数据。
use serde_json::Value;
use std::path::Path;
fn json(root: &Path, name: &str) -> Value {
    serde_json::from_slice(&std::fs::read(root.join(name)).unwrap()).unwrap()
}
#[test]
#[ignore = "requires LASER_NSIGHT_ORACLE and LASER_NSIGHT_RESULT frozen evidence directories"]
fn rust_capture_analysis_matches_original_tool_evidence() {
    let oracle = std::path::PathBuf::from(
        std::env::var_os("LASER_NSIGHT_ORACLE").expect("LASER_NSIGHT_ORACLE"),
    );
    let previous = std::path::PathBuf::from(
        std::env::var_os("LASER_NSIGHT_RESULT").expect("LASER_NSIGHT_RESULT"),
    );
    let seed = json(&previous, "summary.json");
    let temporary = tempfile::tempdir().unwrap();
    let result = temporary.path().join("analysis");
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap();
    let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_nsight_trace"));
    command
        .current_dir(workspace)
        .arg(seed["provenance"]["input"]["path"].as_str().unwrap())
        .arg("--out")
        .arg(&result)
        .arg("--nsight-host")
        .arg(
            Path::new(
                seed["provenance"]["nvperfHostLibrary"]["path"]
                    .as_str()
                    .unwrap(),
            )
            .parent()
            .unwrap(),
        )
        .arg("--pc-reasons");
    if let Some(reference) = seed["provenance"].get("xorReference") {
        command
            .arg("--xor-reference-trace")
            .arg(reference["capture"]["path"].as_str().unwrap())
            .arg("--xor-reference-spv")
            .arg(reference["source"]["path"].as_str().unwrap())
            .arg("--xor-reference-blob")
            .arg(reference["blob"].as_u64().unwrap().to_string())
            .arg("--xor-reference-device")
            .arg(reference["device"].as_u64().unwrap().to_string());
    }
    let output = command.output().unwrap();
    assert!(
        matches!(output.status.code(), Some(0 | 3)),
        "{} {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let old = json(&oracle, "summary.json");
    let new = json(&result, "summary.json");
    assert_eq!(
        old["provenance"]["input"]["sha256"],
        new["provenance"]["input"]["sha256"]
    );
    assert_eq!(new["provenance"]["inputUnchanged"], true);
    let old = json(&oracle, "gpu-windows.json");
    let new = json(&result, "gpu-windows.json");
    for group in ["frames", "dispatches"] {
        let old = old[group].as_array().unwrap();
        let new = new[group].as_array().unwrap();
        assert_eq!(old.len(), new.len());
        for (a, b) in old.iter().zip(new) {
            for key in ["id", "startNs", "endNs", "durationNs", "pipeline"] {
                assert_eq!(a[key], b[key], "{group}/{key}");
            }
        }
    }
    let old = json(&oracle, "shaders.json");
    let new = json(&result, "shaders.json");
    let old = old["pcWindows"].as_array().unwrap();
    let new = new["pcWindows"].as_array().unwrap();
    assert_eq!(old.len(), new.len());
    for (a, b) in old.iter().zip(new) {
        for key in [
            "windowId",
            "totalSamples",
            "unmappedSamples",
            "activeFunctions",
        ] {
            assert_eq!(a[key], b[key], "{key}");
        }
        assert_eq!(a["pcReasons"]["counts"], b["pcReasons"]["counts"]);
    }
    let old = json(&oracle, "counters.json");
    let new = json(&result, "counters.json");
    assert_eq!(old["totalRanges"], new["totalRanges"]);
    assert_eq!(
        old["windows"].as_array().unwrap().len(),
        new["windows"].as_array().unwrap().len()
    );
    for (a, b) in old["windows"]
        .as_array()
        .unwrap()
        .iter()
        .zip(new["windows"].as_array().unwrap())
    {
        assert_eq!(a["windowId"], b["windowId"]);
        assert_eq!(a["coveredNs"], b["coveredNs"]);
        for (name, metric) in a["metrics"].as_object().unwrap() {
            for key in ["durationWeightedMean", "min", "max", "overlapProratedSum"] {
                let x = &metric[key];
                let y = &b["metrics"][name][key];
                if x.is_null() {
                    assert!(y.is_null(), "{name}/{key}");
                } else {
                    let x = x.as_f64().unwrap();
                    let y = y.as_f64().unwrap();
                    assert!(
                        (x - y).abs() < 1e-12 * x.abs().max(1.),
                        "{name}/{key}: {x} != {y}"
                    );
                }
            }
        }
    }
}
