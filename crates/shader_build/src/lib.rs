//! 供构建脚本调用 Slang 编译器，生成模块并向 Cargo 声明编译依赖。

use std::{
    env,
    path::{Path, PathBuf},
    process::Command,
};

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

/// Cargo 的 PROFILE 会把自定义发布配置也报告为 release，输出目录则保留配置名。
pub fn emits_debug_info(out: &Path) -> bool {
    let profile = out
        .ancestors()
        .find(|dir| dir.file_name().is_some_and(|name| name == "build"))
        .and_then(Path::parent)
        .and_then(Path::file_name);
    profile.is_none_or(|name| name != "release-lto")
}

/// 创建 Slang 编译命令，根据输出目录选择调试信息级别。
pub fn compiler(out: &Path) -> Command {
    let mut command = Command::new(env::var_os("SLANGC").unwrap_or_else(|| "slangc".into()));
    let debug = if emits_debug_info(out) { "-g3" } else { "-g0" };
    command.args(["-O3", debug]);
    command
}

/// 跟踪当前着色器与导入模块，并取得该 crate 独立的输出目录。
pub fn output_dir(imports: &[(&str, &str)]) -> Result<PathBuf> {
    println!("cargo:rerun-if-changed=shaders");
    println!("cargo:rerun-if-env-changed=SLANGC");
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
    let status = compiler(out)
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
    Ok(())
}

/// 编译当前 crate 的 Slang 模块，并跟踪导入的预编译模块。
pub fn compile_module(name: &str, imports: &[(&str, &str)]) -> Result<()> {
    let out = output_dir(imports)?;
    let mut compiler = compiler(&out);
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
