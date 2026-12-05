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
    let status = shader_build::compiler(&out)
        .arg(out.join("atmosphere_spectrum_nodes.slang"))
        .arg("-o")
        .arg(out.join("atmosphere_spectrum_nodes.slang-module"))
        .status()?;
    if !status.success() {
        return Err("failed to compile spectral nodes module".into());
    }
    // 文件名保持简短；模块保留域前缀，避免与引擎 sampling 模块重名。
    for module in [
        "atmosphere_parameters",
        "atmosphere_sampling",
        "atmosphere_volume",
        "atmosphere_spectrum",
        "atmosphere_view_fog",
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
    pack_params_file("params", out)?;
    let d65_scale = pack_d65_params(out)?;
    let nodes = spectral_nodes(out)?;
    for group in 0..2 {
        let name = format!("medium8-{group}");
        let text = fs::read_to_string(format!("data/{name}.txt"))?;
        let rows = text
            .lines()
            .next()
            .ok_or("missing medium header")?
            .split_ascii_whitespace()
            .nth(1)
            .ok_or("missing medium row count")?
            .parse()?;
        table_build::pack(&name, rows, 1, 32, out)?;
        let name = format!("params8-{group}");
        pack_params_file(&name, out)?;
        let mut bytes = fs::read(out.join(format!("{name}.le")))?;
        for lane in 0..4 {
            let nm = f32::from(nodes[group * 4 + lane]);
            let power = (f64::from(color::rgb_spectrum::d65_normalized(nm)) * d65_scale) as f32;
            bytes[4 * (28 + lane)..4 * (29 + lane)].copy_from_slice(&power.to_le_bytes());
        }
        fs::write(out.join(format!("{name}.le")), bytes)?;
    }
    Ok(())
}

fn pack_params_file(name: &str, out: &std::path::Path) -> shader_build::Result<()> {
    const GROUPS: &str = "size_steps view sun dims offsets0 offsets1 medium solar rgb[0] rgb[1] rgb[2] rgb[3] solve extra mapping sky optical_segments[0] optical_segments[1] optical_segments[2] optical_segments[3] optical_segments[4] optical_segments[5] angular_mapping importance batch";
    let path = format!("data/{name}.txt");
    println!("cargo:rerun-if-changed={path}");
    let text = fs::read_to_string(&path)?;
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
        return Err(format!("{path}: unexpected row").into());
    }
    fs::write(out.join(format!("{name}.le")), bytes)?;
    Ok(())
}

// 原始标定另存不改；生产解使用D65节点，并保留原太阳的CIE Y积分和旧RGB接口的标定。
fn pack_d65_params(out: &std::path::Path) -> shader_build::Result<f64> {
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
    Ok(d65_scale)
}

// 节点位置和物理表一起导入；构建时核对配对，Rust/Slang共用同一个标定，避免节点与系数错位。
fn spectral_nodes(out: &std::path::Path) -> shader_build::Result<[u16; 8]> {
    use sha2::{Digest, Sha256};
    let path = "data/spectral8-provenance.json";
    println!("cargo:rerun-if-changed={path}");
    let record: serde_json::Value = serde_json::from_slice(&fs::read(path)?)?;
    let nodes: Vec<u16> = record["wavelengths_nm"]
        .as_array()
        .ok_or("missing spectral nodes")?
        .iter()
        .map(|v| {
            v.as_u64()
                .and_then(|v| u16::try_from(v).ok())
                .ok_or("invalid spectral node")
        })
        .collect::<Result<_, _>>()?;
    let nodes: [u16; 8] = nodes
        .try_into()
        .map_err(|_| "expected eight spectral nodes")?;
    if nodes.iter().any(|v| !(380..=780).contains(v)) || !nodes.windows(2).all(|v| v[0] < v[1]) {
        return Err("spectral nodes must be increasing in 380..780 nm".into());
    }
    for group in 0..2 {
        for name in [
            format!("medium8-{group}.txt"),
            format!("params8-{group}.txt"),
        ] {
            let path = format!("data/{name}");
            println!("cargo:rerun-if-changed={path}");
            let canonical = fs::read_to_string(&path)?.replace("\r\n", "\n");
            let hash: String = Sha256::digest(canonical.as_bytes())
                .iter()
                .map(|v| format!("{v:02x}"))
                .collect();
            if record["tables"][&name].as_str() != Some(hash.as_str()) {
                return Err(format!("{path}: spectral coefficient provenance mismatch").into());
            }
        }
    }
    let rust = nodes.map(|v| v.to_string()).join(", ");
    fs::write(
        out.join("spectral8_nodes.rs"),
        format!(
            "/// 原生八波段节点；与物理介质表由同一provenance生成，连续两个float4分别完整求解。\npub const SPECTRAL_WAVELENGTHS_NM: [u16; 8] = [{rust}];\n"
        ),
    )?;
    let slang = nodes.map(|v| format!("{v}.0")).join(", ");
    fs::write(
        out.join("atmosphere_spectrum_nodes.slang"),
        format!(
            "// Generated from spectral8-provenance.json.\nmodule atmosphere_spectrum_nodes;\npublic static const float SPECTRAL_NODES_NM[8] = {{{slang}}};\n"
        ),
    )?;
    Ok(nodes)
}
