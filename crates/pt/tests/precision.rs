use std::{env, process::Command};

#[test]
fn only_endpoint_arithmetic_requires_no_contraction() {
    for (entry, protected) in [("endpoint", true), ("roulette", false), ("chain", false)] {
        let result = Command::new(env::var_os("SLANGC").unwrap_or_else(|| "slangc".into()))
            .args([
                "-O3",
                "tests/precision.slang",
                "-I",
                pt::SHADER_DIR,
                "-entry",
                entry,
                "-target",
                "spirv-asm",
                "-profile",
                "spirv_1_4",
                "-emit-spirv-directly",
            ])
            .output()
            .expect("run slangc");
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let assembly = String::from_utf8(result.stdout).expect("SPIR-V assembly");
        assert!(assembly.contains("OpEntryPoint"), "{entry}");
        assert_eq!(
            assembly
                .lines()
                .any(|line| line.trim_end().ends_with(" NoContraction")),
            protected,
            "{entry}"
        );
    }
}
