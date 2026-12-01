//! 原生泛光的固定程序，CPU 核生成与读取可独立使用。

#[cfg(feature = "vulkan")]
#[path = "src/aperture_layout.rs"]
mod aperture_layout;
#[cfg(feature = "vulkan")]
#[path = "src/texture.rs"]
mod texture;

#[cfg(not(feature = "vulkan"))]
fn main() {}

#[cfg(feature = "vulkan")]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use std::fmt::Write as _;
    const PRECISE: &[&str] = &["-fp-mode", "precise"];
    let out = shader_build::output_dir(&[])?;
    println!("cargo:rerun-if-changed=src/aperture_layout.rs");
    println!("cargo:rerun-if-changed=src/texture.rs");
    println!("cargo:rerun-if-changed=../shader_math/shaders/math.slang");
    let compute = |source: &str, entry: &str, output: &str, args: &[&str]| {
        let mut options = vec!["-I", "shaders", "-I", "../shader_math/shaders"];
        options.extend_from_slice(args);
        shader_build::compile_entry(
            &out,
            source,
            entry,
            "compute",
            "spirv_1_4",
            &options,
            output,
        )
    };
    for stem in [
        "kernel_rows",
        "kernel_columns",
        "forward_rows",
        "filter_columns",
        "composite_rows",
        "wide_kernel_rows",
        "wide_kernel_columns",
        "wide_forward_rows",
        "wide_filter_columns",
        "wide_composite_rows",
    ] {
        compute(
            "shaders/bloom_compute.slang",
            &format!("{stem}_main"),
            &format!("{stem}.spv"),
            PRECISE,
        )?;
    }
    // 行与列分别打包。构建表只列实际着色器，宿主直接从同一张表选长度。
    let rows = [
        (256, 128),
        (1024, 128),
        (1920, 192),
        (2304, 128),
        (2880, 192),
        (3584, 256),
        (3840, 128),
        (4800, 192),
        (5760, 192),
        (6144, 256),
    ];
    let columns = [
        (256, 128),
        (1024, 128),
        (1152, 128),
        (1440, 96),
        (1920, 192),
        (2048, 256),
        (2400, 160),
        (2560, 128),
        (3072, 256),
        (3840, 128),
        (5376, 256),
    ];
    let mut table = String::from("const RECT_PROGRAMS: RectPrograms<'static> = RectPrograms {");
    for (name, axes, entries) in [
        (
            "rows",
            rows.as_slice(),
            ["rect_kernel_rows", "rect_forward_rows", "rect_inverse_rows"].as_slice(),
        ),
        (
            "columns",
            columns.as_slice(),
            ["rect_kernel_columns", "rect_filter_columns"].as_slice(),
        ),
    ] {
        write!(table, "{name}: &[")?;
        for &(length, lanes) in axes {
            let lanes: u32 = lanes;
            let lane_radix = lanes >> lanes.trailing_zeros();
            let mut factors = [1; 4];
            let mut slots = length / lanes;
            for factor in &mut factors {
                if let Some(divisor) = [2, 3, 5, 7].into_iter().find(|d| slots.is_multiple_of(*d)) {
                    *factor = divisor;
                    slots /= divisor;
                }
            }
            assert!(
                length.is_multiple_of(lanes)
                    && slots == 1
                    && lanes <= 256
                    && lanes.is_multiple_of(4)
                    && matches!(lane_radix, 1 | 3 | 5)
            );
            let lanes_define = format!("-DFFT_LANES={lanes}");
            let radix_define = format!("-DFFT_LANE_RADIX={lane_radix}");
            let factor_defines = factors
                .into_iter()
                .enumerate()
                .map(|(index, radix)| format!("-DFFT_R{index}={radix}"))
                .collect::<Vec<_>>();
            let mut args = PRECISE.to_vec();
            args.extend([lanes_define.as_str(), radix_define.as_str()]);
            args.extend(factor_defines.iter().map(String::as_str));
            write!(table, "({length}, {lanes}, [")?;
            for &entry in entries {
                let output = format!("{entry}_{length}.spv");
                write!(
                    table,
                    "Shader {{ spirv: include_bytes!(concat!(env!(\"OUT_DIR\"),\"/{output}\")), entry: c\"{entry}\" }},"
                )?;
                compute("shaders/rect_compute.slang", entry, &output, &args)?;
            }
            table.push_str("]),");
        }
        table.push_str("],");
    }
    table.push_str("};");
    let mut pupil_table = String::from("const FFT: &[(u32,[Shader<'static>;2])] = &[");
    if cfg!(feature = "calibration_gpu") {
        for entry in [
            "interpolate_rows",
            "integrate_cells",
            "project_pixels",
            "square_pixels",
            "rasterize_pupil",
        ] {
            let source = if entry == "rasterize_pupil" {
                "shaders/pupil_fourier.slang"
            } else {
                "shaders/pupil_integral.slang"
            };
            compute(source, entry, &format!("{entry}.spv"), PRECISE)?;
        }
        for n in [128, 256, 512, 1024, 2048, 4096, 8192] {
            write!(pupil_table, "({n},[")?;
            for entry in ["pupil_rows", "pupil_columns"] {
                let output = format!("{entry}_{n}.spv");
                write!(
                    pupil_table,
                    "Shader{{spirv:include_bytes!(concat!(env!(\"OUT_DIR\"),\"/{output}\")),entry:c\"{entry}\"}},"
                )?;
                compute(
                    "shaders/pupil_fourier.slang",
                    entry,
                    &output,
                    &[&format!("-DPUPIL_FFT_SIZE={n}"), "-fp-mode", "precise"],
                )?;
            }
            pupil_table.push_str("]),");
        }
    }
    pupil_table.push_str("];");
    use aperture_layout::{APERTURE_SIDE, CORE_SIDE};
    for name in ["camera", "pupil"] {
        let path = format!("data/{name}.ktx2");
        println!("cargo::rerun-if-changed={path}");
        let pixels = texture::read_rgb32f(&std::fs::read(path)?, [APERTURE_SIDE as u32; 2])?;
        let border = (APERTURE_SIDE - CORE_SIDE) / 2;
        let mut core = Vec::new();
        core.try_reserve_exact(CORE_SIDE * CORE_SIDE * 12)?;
        for y in border..border + CORE_SIDE {
            let start = (y * APERTURE_SIDE + border) * 12;
            core.extend_from_slice(&pixels[start..start + CORE_SIDE * 12]);
        }
        std::fs::write(out.join(format!("{name}-core.rgb32le")), core)?;
    }
    std::fs::write(out.join("rect_programs.rs"), table)?;
    std::fs::write(out.join("pupil_programs.rs"), pupil_table)?;
    Ok(())
}
