//! 供构建脚本调用 Slang 编译器，生成模块并向 Cargo 声明编译依赖。

use std::{
    env,
    path::{Path, PathBuf},
    process::Command,
};

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

/// 沿用 Cargo 的目标调试信息级别。独立运行测试时使用编译该工具的配置。
pub fn emits_debug_info() -> bool {
    env::var("DEBUG").map_or(cfg!(debug_assertions), |level| {
        !matches!(level.as_str(), "false" | "0" | "none")
    })
}

/// 在最终可执行文件和动态库的构建脚本中调用。MSVC 目标即使设了 strip，
/// rustc 仍传入 /DEBUG。发布时关闭 PDB 及 PE 的 CodeView 记录。
pub fn configure_native_link() {
    if !emits_debug_info() && env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg=/DEBUG:NONE");
    }
}

/// 所有配置均优化到 O3，仅调试构建带源码与行号。
pub fn compiler() -> Command {
    let mut command = Command::new(env::var_os("SLANGC").unwrap_or_else(|| "slangc".into()));
    command.args(["-O3", if emits_debug_info() { "-g3" } else { "-g0" }]);
    command
}

/// 跟踪当前着色器与导入模块，并取得该 crate 独立的输出目录。
pub fn output_dir(imports: &[(&str, &str)]) -> Result<PathBuf> {
    println!("cargo:rerun-if-changed=shaders");
    println!("cargo:rerun-if-env-changed=SLANGC");
    println!("cargo:rerun-if-env-changed=SPIRV_OPT");
    for &(dir, module) in imports {
        println!("cargo:rerun-if-changed={dir}/{module}.slang-module");
    }
    Ok(env::var_os("OUT_DIR").ok_or("missing OUT_DIR")?.into())
}

/// 编译单个 SPIR-V 入口；调用者指定阶段、目标配置和变体参数。
pub fn compile_entry(
    out: &Path,
    source: &str,
    entry: &str,
    stage: &str,
    profile: &str,
    options: &[&str],
    output: &str,
) -> Result<()> {
    let status = compiler()
        .arg(source)
        .args([
            "-target",
            "spirv",
            "-profile",
            profile,
            "-entry",
            entry,
            "-stage",
            stage,
            "-fvk-use-entrypoint-name",
        ])
        .args(options)
        .arg("-o")
        .arg(out.join(output))
        .status()?;
    if !status.success() {
        return Err(format!("failed to compile shader entry {entry} ({status})").into());
    }
    // Slang 的 -g0 仍会写 OpName。仅在最终 SPIR-V 上剥离，导入模块仍可参与后续编译。
    if !emits_debug_info() {
        let path = out.join(output);
        let status = Command::new(env::var_os("SPIRV_OPT").unwrap_or_else(|| "spirv-opt".into()))
            .args(["--strip-nonsemantic", "--strip-debug"])
            .arg(&path)
            .arg("-o")
            .arg(&path)
            .status()
            .map_err(|error| format!("failed to launch spirv-opt for {output} ({error})"))?;
        if !status.success() {
            return Err(format!("failed to strip {output} ({status})").into());
        }
    }
    Ok(())
}

/// 编译当前 crate 的 Slang 模块，并跟踪导入的预编译模块。
pub fn compile_module(name: &str, imports: &[(&str, &str)]) -> Result<()> {
    let out = output_dir(imports)?;
    let mut compiler = compiler();
    compiler.arg("-I").arg(&out);
    for &(dir, _) in imports {
        compiler.args(["-I", dir]);
    }
    let status = compiler
        .arg(format!("shaders/{name}.slang"))
        .args(["-I", "shaders", "-o"])
        .arg(out.join(format!("{name}.slang-module")))
        .status()
        .map_err(|error| format!("failed to launch slangc ({error})"))?;
    if !status.success() {
        return Err(format!("failed to compile shader module {name} ({status})").into());
    }
    Ok(())
}
