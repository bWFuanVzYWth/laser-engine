fn main() -> Result<(), Box<dyn std::error::Error>> {
    // 与 Slang 的默认包宽度共享唯一配置源；不能让宿主分配量与 Fog/Guide 的 stride 漂移。
    let config = format!("{}/spectrum_config.slangh", openpbr::SHADER_DIR);
    println!("cargo:rerun-if-changed={config}");
    let source = std::fs::read_to_string(config)?;
    let channels: u32 = source
        .lines()
        .find_map(|line| line.strip_prefix("#define SPECTRAL_CHANNELS "))
        .ok_or("missing default SPECTRAL_CHANNELS")?
        .trim()
        .parse()?;
    if channels != 4 {
        return Err("unsupported default SPECTRAL_CHANNELS".into());
    }
    let layout = std::path::PathBuf::from(std::env::var_os("OUT_DIR").ok_or("missing OUT_DIR")?);
    std::fs::write(
        layout.join("fog_layout.rs"),
        format!(
            "/// 游戏默认波长包宽度，与 Slang spectrum_config.slangh 同源。\n\
             pub const SPECTRAL_CHANNELS: u32 = {channels};\n\
             /// 每像素 FP32 透射率及散射光，按 uint4 补齐；默认四通道为 32 B。\n\
             pub const VIEW_FOG_BYTES_PER_PIXEL: u32 = (2 * SPECTRAL_CHANNELS).div_ceil(4) * 16;\n"
        ),
    )?;
    println!("cargo:rerun-if-env-changed=LASER_VOXEL_MATERIAL_DIR");
    let material_dir = match std::env::var("LASER_VOXEL_MATERIAL_DIR") {
        Ok(dir) => dir,
        Err(std::env::VarError::NotPresent) => {
            format!("{}/shaders/default", env!("CARGO_MANIFEST_DIR"))
        }
        Err(error) => return Err(error.into()),
    };
    println!("cargo:rustc-env=VOXEL_MATERIAL_DIR={material_dir}");
    let modules = [
        (material_dir.as_str(), "voxel_pigment"),
        (atmosphere::SHADER_DIR, "atmosphere_sampling"),
        (atmosphere::SHADER_DIR, "atmosphere_volume"),
        (atmosphere::SHADER_DIR, "atmosphere_view_fog"),
        (atmosphere::SHADER_DIR, "atmosphere_spectrum"),
        (offline_pt::SHADER_DIR, "offline_pt"),
        (voxel_material::SHADER_DIR, "mers"),
        (openpbr::SHADER_DIR, "api"),
        (color::SHADER_DIR, "color"),
        (color::SHADER_DIR, "rgb_spectrum"),
        (color::SHADER_DIR, "visible_wavelengths"),
        (light_tree::SHADER_DIR, "light_tree"),
        (pt::SHADER_DIR, "pt"),
        (shader_math::SHADER_DIR, "math"),
        (sampling::SHADER_DIR, "sampling"),
        (brdf::SHADER_DIR, "brdf"),
    ];
    voxel_surface::compile_ray_programs("shaders/path_trace.slang", &modules, true)?;

    // 独立编译宽度 1 的后缀。命中程序沿用 PT，miss 同时接受采样键和单波长。
    let omm_module = format!("{}/opacity_micromap.slang", voxel_surface::SHADER_DIR);
    for (name, pass) in [("prefix", 1), ("suffix", 2), ("resolve", 3), ("miss", 1)] {
        let define = format!("-DDISPERSION_PASS={pass}");
        for (omm, ser, tag) in [
            (false, false, ""),
            (false, true, "_ser"),
            (true, false, "_omm"),
            (true, true, "_omm_ser"),
        ] {
            if matches!(name, "miss" | "resolve") && !tag.is_empty() {
                continue;
            }
            let mut options = vec![
                "-I",
                voxel_surface::SHADER_DIR,
                "-emit-spirv-directly",
                &define,
            ];
            for (dir, _) in modules {
                options.extend(["-I", dir]);
            }
            if pass == 2 {
                options.push("-DSPECTRAL_CHANNELS=1");
            }
            if omm {
                options.push(&omm_module);
            }
            if ser {
                options.extend([
                    "-DMATERIAL_SER=1",
                    "-capability",
                    "spvShaderInvocationReorderEXT",
                ]);
            }
            let (entry, stage) = if name == "miss" {
                ("miss_main", "miss")
            } else {
                ("raygen_main", "raygeneration")
            };
            shader_build::compile_entry(
                &layout,
                "shaders/path_trace.slang",
                entry,
                stage,
                "spirv_1_5",
                &options,
                &format!("dispersion_{name}{tag}.spv"),
            )?;
        }
    }

    #[cfg(feature = "vcm")]
    {
        let mut flags = vec![
            "-I",
            voxel_surface::SHADER_DIR,
            "-I",
            vcm::SHADER_DIR,
            "-DOFFLINE_PHOTONS=1",
            "-DSPECTRAL_CHANNELS=1",
            "-emit-spirv-directly",
        ];
        for (dir, _) in modules {
            flags.extend(["-I", dir]);
        }
        for (entry, stage, suffix) in [
            ("closest_hit_main", "closesthit", "hit"),
            ("miss_main", "miss", "miss"),
            ("any_hit_main", "anyhit", "any_hit"),
            ("raygen_main", "raygeneration", "gather"),
            ("raygen_main", "raygeneration", "mono"),
            ("raygen_main", "raygeneration", "emit"),
            ("raygen_main", "raygeneration", "layered"),
            ("raygen_main", "raygeneration", "resolve"),
        ] {
            let mut mode = flags.clone();
            if suffix == "mono" {
                mode.push("-DPHOTON_MONO=1");
            }
            if suffix == "layered" {
                mode.push("-DPHOTON_LAYERED=1");
            }
            if suffix == "resolve" {
                mode.push("-DPHOTON_RESOLVE=1");
            }
            if suffix == "emit" {
                mode.push("-DPHOTON_EMIT=1");
            }
            let omm_module = format!("{}/opacity_micromap.slang", voxel_surface::SHADER_DIR);
            for (omm, ser, tag) in [
                (false, false, ""),
                (false, true, "_ser"),
                (true, false, "_omm"),
                (true, true, "_omm_ser"),
            ] {
                if (suffix == "resolve" && !tag.is_empty())
                    || (ser && stage != "raygeneration")
                    || (omm && !matches!(stage, "raygeneration" | "anyhit"))
                {
                    continue;
                }
                let mut options = mode.clone();
                if omm {
                    options.push(&omm_module);
                }
                if ser {
                    options.extend([
                        "-DMATERIAL_SER=1",
                        "-capability",
                        "spvShaderInvocationReorderEXT",
                    ]);
                }
                shader_build::compile_entry(
                    &layout,
                    "shaders/offline_vcm.slang",
                    entry,
                    stage,
                    "spirv_1_5",
                    &options,
                    &format!("vcm_{suffix}{tag}.spv"),
                )?;
            }
        }
    }
    Ok(())
}
