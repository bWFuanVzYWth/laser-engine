mod table_build;
use std::{fmt::Write, fs};

fn main() -> shader_build::Result<()> {
    let imports = [
        (shader_math::SHADER_DIR, "math"),
        (color::SHADER_DIR, "color"),
    ];
    let out = shader_build::output_dir(&imports)?;
    table_build::pack("medium", 12474, 1, 32, &out)?;
    pack_params(&out)?;
    // 文件名保持简短；模块保留域前缀，避免与引擎 sampling 模块重名。
    for module in [
        "atmosphere_parameters",
        "atmosphere_sampling",
        "atmosphere_spectrum",
        "atmosphere_epipolar",
        "atmosphere_shadow_math",
        "atmosphere_terrain_frame",
        "atmosphere_shadow_resolve",
        "atmosphere_terrain_composite",
    ] {
        let source = module.strip_prefix("atmosphere_").unwrap();
        let mut compiler = shader_build::compiler(&out);
        compiler
            .arg(format!("shaders/{source}.slang"))
            .args(["-I", "shaders", "-I"])
            .arg(&out);
        for (directory, _) in imports {
            compiler.args(["-I", directory]);
        }
        let status = compiler
            .arg("-o")
            .arg(out.join(format!("{module}.slang-module")))
            .status()?;
        if !status.success() {
            return Err(format!("failed to compile module {module} ({status})").into());
        }
    }
    // 索引对应 compute.slang 的 B0..B23，顺序就是各入口的紧密 binding 编号。
    const COMPUTE: [(&str, &str, &[u32]); 11] = [
        ("compute", "optical_depth", &[0, 1, 11]),
        ("compute", "prepare_directions", &[0, 1, 16]),
        ("compute", "trace_incident_first", &[0, 1, 2, 5, 6, 16, 7]),
        (
            "compute",
            "trace_incident_multiple",
            &[0, 1, 2, 3, 4, 5, 6, 16, 7, 18],
        ),
        ("compute", "incident_moments", &[0, 16, 7, 17, 19, 9]),
        ("compute", "scattering_source", &[0, 1, 8, 4, 16, 7, 17]),
        ("compute", "ground_direct", &[0, 1, 2, 6, 10]),
        ("compute", "ground_multiple", &[0, 1, 2, 6, 16, 7, 10]),
        ("compute", "build_sky", &[0, 1, 2, 3, 4, 5, 6, 18, 20, 14]),
        (
            "compute",
            "build_aerial",
            &[0, 1, 2, 3, 4, 5, 6, 18, 21, 22, 23],
        ),
        (
            "terrain_integrate",
            "terrain_integrate",
            &[0, 1, 2, 3, 4, 5, 6, 18],
        ),
    ];

    let options = [
        "-emit-spirv-directly",
        "-I",
        "shaders",
        "-I",
        shader_math::SHADER_DIR,
        "-I",
        color::SHADER_DIR,
    ];
    for (source, entry, resources) in COMPUTE {
        let directory = out.join(entry);
        fs::create_dir_all(&directory)?;
        let mut bindings = String::from("module atmosphere_bindings;\n");
        for i in 0..24 {
            let binding = resources
                .iter()
                .position(|&r| r == i)
                .unwrap_or(64 + i as usize);
            writeln!(bindings, "public static const let B{i}: uint = {binding};")?;
        }
        fs::write(directory.join("atmosphere_bindings.slang"), bindings)?;
        let mut args = options.to_vec();
        args.extend([
            "-I",
            directory.to_str().ok_or("invalid OUT_DIR")?,
            "-I",
            out.to_str().ok_or("invalid OUT_DIR")?,
        ]);
        shader_build::compile_entry(
            &out,
            &format!("shaders/{source}.slang"),
            entry,
            "compute",
            "spirv_1_4",
            &args,
            &format!("{entry}.spv"),
        )?;
    }
    if std::env::var_os("CARGO_FEATURE_VULKAN").is_none() {
        return Ok(());
    }
    let mut options = options.to_vec();
    options.extend(["-I", out.to_str().ok_or("invalid OUT_DIR")?]);
    for (source, entry) in [
        ("shadow_prepare", "shadow_prepare"),
        ("shadow_demand", "shadow_segments"),
        ("shadow_demand", "shadow_demand"),
        ("terrain_resolve", "terrain_resolve"),
    ] {
        shader_build::compile_entry(
            &out,
            &format!("shaders/{source}.slang"),
            entry,
            "compute",
            "spirv_1_4",
            &options,
            &format!("{entry}.spv"),
        )?;
    }
    Ok(())
}

fn pack_params(out: &std::path::Path) -> shader_build::Result<()> {
    const GROUPS: &str = "size_steps view sun dims offsets0 offsets1 medium solar rgb[0] rgb[1] rgb[2] rgb[3] solve extra mapping sky optical_segments[0] optical_segments[1] optical_segments[2] optical_segments[3] optical_segments[4] optical_segments[5] angular_mapping importance batch";
    let path = "data/params.txt";
    println!("cargo:rerun-if-changed={path}");
    let text = fs::read_to_string(path)?;
    let mut rows = text.lines();
    let mut bytes = Vec::with_capacity(400);
    for key in GROUPS.split_ascii_whitespace() {
        let invalid = || format!("{path}: invalid {key} row");
        let mut cols = rows.next().ok_or_else(invalid)?.split_ascii_whitespace();
        if cols.next() != Some(key) {
            return Err(invalid().into());
        }
        for _ in 0..4 {
            let v = cols.next().ok_or_else(invalid)?;
            let word = match key {
                "size_steps" | "dims" | "offsets0" | "offsets1" | "solve" | "extra" | "mapping"
                | "sky" | "batch" => v.parse::<u32>()?,
                _ => {
                    let x: f32 = v.parse()?;
                    if !x.is_finite() {
                        return Err(invalid().into());
                    }
                    x.to_bits()
                }
            };
            bytes.extend(word.to_le_bytes());
        }
        if cols.next().is_some() {
            return Err(invalid().into());
        }
    }
    if rows.next().is_some() {
        return Err("data/params.txt: unexpected row".into());
    }
    fs::write(out.join("params.le"), bytes)?;
    pack_d65_params(out)?;
    Ok(())
}

// 原始标定另存不改；生产解使用D65节点，并保留原太阳的CIE Y积分和旧RGB接口的标定。
fn pack_d65_params(out: &std::path::Path) -> shader_build::Result<()> {
    let mut bytes = fs::read(out.join("params.le"))?;
    let read = |i: usize| f32::from_le_bytes(bytes[4 * i..4 * i + 4].try_into().unwrap());
    let source: [f32; 4] = std::array::from_fn(|i| read(28 + i));
    let columns: [f32; 16] = std::array::from_fn(|i| read(32 + i));
    let nodes = [450_f64, 510., 580., 650.];
    let mut source_y = 0.;
    let mut d65_y = 0.;
    for nm in 360..=830 {
        let wavelength = f64::from(nm);
        let k = if nm < 510 {
            0
        } else if nm < 580 {
            1
        } else {
            2
        };
        let t = (wavelength / nodes[k]).ln() / (nodes[k + 1] / nodes[k]).ln();
        let power =
            (f64::from(source[k]).ln() * (1. - t) + f64::from(source[k + 1]).ln() * t).exp();
        let weight = color::spectrum::cie_sample(wavelength)[1]
            * if nm == 360 || nm == 830 { 0.5 } else { 1. };
        source_y += power * weight;
        d65_y += f64::from(color::rgb_spectrum::d65_normalized(nm as f32)) * weight;
    }
    let d65_scale = source_y / d65_y;
    let solar = nodes
        .map(|nm| (f64::from(color::rgb_spectrum::d65_normalized(nm as f32)) * d65_scale) as f32);
    for k in 0..4 {
        bytes[4 * (28 + k)..4 * (29 + k)].copy_from_slice(&solar[k].to_le_bytes());
        // 旧四节点RGB接口沿用拟合结果；逐波长输运线性，源谱比例并入对应转换列。
        // 原生光谱消费者不读取这些列，须用传输系数乘完整D65重建。
        for c in 0..4 {
            let v = columns[4 * k + c] * source[k] / solar[k];
            let i = 32 + 4 * k + c;
            bytes[4 * i..4 * i + 4].copy_from_slice(&v.to_le_bytes());
        }
    }
    fs::write(out.join("d65_params.le"), bytes)?;
    fs::write(
        out.join("solar_d65.rs"),
        format!(
            "/// D65太空太阳的谱尺度：完整归一化D65乘此值，保留原太阳的CIE Y积分（非683 lm/W照度）。\npub const SOLAR_D65_SCALE: f32 = {:.9e}_f32;\n",
            d65_scale as f32
        ),
    )?;
    Ok(())
}
