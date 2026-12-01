fn main() -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(feature = "dlss-rr")]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        build_streamline()?;
    }
    Ok(())
}

#[cfg(feature = "dlss-rr")]
fn build_streamline() -> Result<(), Box<dyn std::error::Error>> {
    use std::{path::PathBuf, process::Command};

    if std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() != Ok("x86_64") {
        return Ok(());
    }

    println!("cargo:rerun-if-env-changed=STREAMLINE_SDK");
    for path in [
        "native/bridge.cpp",
        "native/bridge.h",
        "setup.ps1",
        "sdk-lock.json",
    ] {
        println!("cargo:rerun-if-changed={path}");
    }
    let verification = Command::new("powershell.exe")
        // PowerShell 7 的 PSModulePath 不适用于系统 Windows PowerShell。
        .env_remove("PSModulePath")
        .args([
            "-NoProfile",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            "[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false); & './setup.ps1' -VerifyOnly -PassThru",
        ])
        .output()?;
    if !verification.status.success() {
        return Err(format!(
            "Streamline SDK 校验失败：{}{}",
            String::from_utf8_lossy(&verification.stdout),
            String::from_utf8_lossy(&verification.stderr)
        )
        .into());
    }
    let sdk = String::from_utf8(verification.stdout)?;
    let sdk = PathBuf::from(sdk.trim_end_matches(['\r', '\n']));
    if !sdk.is_absolute() {
        return Err("Streamline SDK 校验未返回绝对路径".into());
    }
    for dir in [
        "include",
        "vulkan-headers/include",
        "bin",
        "licenses",
        "3rd-party-licenses.md",
    ] {
        println!("cargo:rerun-if-changed={}", sdk.join(dir).display());
    }
    let mut bridge = cc::Build::new();
    bridge
        .cpp(true)
        .std("c++17")
        .flag_if_supported("/EHsc")
        .flag_if_supported("/utf-8")
        .include(sdk.join("include"))
        .include(sdk.join("vulkan-headers/include"))
        .file("native/bridge.cpp");
    if std::env::var_os("CARGO_FEATURE_GPU_TESTS").is_some() {
        println!("cargo:rerun-if-changed=test_support/frames.cpp");
        bridge.file("test_support/frames.cpp");
    }
    bridge.try_compile("laser_streamline")?;
    let output = PathBuf::from(std::env::var_os("OUT_DIR").ok_or("missing OUT_DIR")?);
    // 自定义profile的PROFILE仍可能为release；从Cargo的build包输出槽定位真实目录。
    // 同时适用于build/<package-hash>/out及build/<package>/<hash>/out。
    let profile = output
        .ancestors()
        .find(|path| path.file_name().is_some_and(|name| name == "build"))
        .and_then(std::path::Path::parent)
        .ok_or("OUT_DIR 不在 Cargo profile 目录内")?;
    for target in [
        profile.to_path_buf(),
        profile.join("deps"),
        profile.join("examples"),
        output.clone(),
    ] {
        std::fs::create_dir_all(&target)?;
        for name in [
            "sl.interposer.dll",
            "sl.common.dll",
            "sl.dlss_d.dll",
            "nvngx_dlssd.dll",
        ] {
            std::fs::copy(sdk.join("bin/x64").join(name), target.join(name))?;
        }
        for (source, name) in [
            ("licenses/NVIDIA-Streamline.txt", "NVIDIA-Streamline.txt"),
            ("3rd-party-licenses.md", "streamline-licenses.md"),
            ("bin/x64/nvngx_dlss.license.txt", "nvngx_dlss.license.txt"),
        ] {
            std::fs::copy(sdk.join(source), target.join(name))?;
        }
    }
    Ok(())
}
