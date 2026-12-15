#[path = "build/aces_tables.rs"]
mod aces_tables;

#[allow(dead_code)]
#[path = "src/prime_drt.rs"]
mod prime_drt;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").ok_or("missing OUT_DIR")?);
    println!("cargo:rerun-if-changed=build/aces_tables.rs");
    aces_tables::generate(&out.join("aces2_tables.slang"))?;
    println!("cargo:rerun-if-changed=src/prime_drt.rs");
    let defaults = prime_drt::PrimeDrtSettings::DEFAULT
        .prepare(1.0)?
        .to_array();
    let [exposure, peak, encoded, hue, saturation, start, _, _] = defaults;
    std::fs::write(
        out.join("prime_sdr_defaults.slang"),
        format!(
            "static const drt::PrimeDrtParameters PRIME_SDR_DEFAULTS = {{ {exposure:?}, {peak:?}, {encoded:?}, {hue:?}, {saturation:?}, {start:?}, float2(0) }};\n"
        ),
    )?;
    for module in [
        "drt_clamp",
        "drt_reinhard",
        "prime_drt",
        "drt_exposure",
        "drt",
    ] {
        shader_build::compile_module(module, &[(color::SHADER_DIR, "color")])?;
    }
    println!("cargo:rustc-check-cfg=cfg(shader_debug_info)");
    if shader_build::emits_debug_info() {
        println!("cargo:rustc-cfg=shader_debug_info");
    }
    let options = [
        "-emit-spirv-directly",
        "-I",
        out.to_str().ok_or("invalid OUT_DIR")?,
        "-I",
        color::SHADER_DIR,
        "-I",
        "shaders",
    ];
    for (define, name) in [
        ("-DDISPLAY_MAP=aces2", "display"),
        ("-DDISPLAY_MAP=clamp", "display_clamp"),
        ("-DDISPLAY_MAP=reinhard", "display_reinhard"),
        ("-DDISPLAY_PRIME=1", "display_prime"),
    ] {
        for (meter, suffix) in [
            ("-DMETERED=0", ""),
            ("-DMETERED=1", "_metered"),
            ("-DMETERED=1", "_rr"),
            ("-DMETERED=1", "_linear"),
            ("-DMETERED=1", "_linear_rr"),
        ] {
            let mut args = options.to_vec();
            args.extend([define, meter]);
            if suffix.starts_with("_linear") {
                args.push("-DLINEAR_DISPLAY=1");
            }
            if suffix.ends_with("_rr") {
                args.push("-DRR_FILM=1");
            }
            shader_build::compile_entry(
                &out,
                "shaders/display.slang",
                "display_main",
                "compute",
                "spirv_1_5",
                &args,
                &format!("{name}{suffix}.spv"),
            )?;
        }
    }
    shader_build::compile_entry(
        &out,
        "shaders/encode.slang",
        "encode_main",
        "compute",
        "spirv_1_5",
        &options,
        "encode.spv",
    )?;
    let mut rr = options.to_vec();
    rr.push("-DRR_FILM=1");
    shader_build::compile_entry(
        &out,
        "shaders/exposure_compute.slang",
        "histogram_main",
        "compute",
        "spirv_1_5",
        &rr,
        "histogram_rr.spv",
    )?;
    for entry in ["histogram_main", "update_main"] {
        shader_build::compile_entry(
            &out,
            "shaders/exposure_compute.slang",
            entry,
            "compute",
            "spirv_1_5",
            &options,
            &format!("{entry}.spv"),
        )?;
    }
    Ok(())
}
