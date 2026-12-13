use crate::SHADER_DIR;
/// 为调用方的 first_hit.slang 编译游戏与回放共用的光追入口。
pub fn compile() -> shader_build::Result<()> {
    compile_program("shaders/first_hit.slang", &[(color::SHADER_DIR, "color")])
}
/// 为指定渲染入口编译独立的四阶段管线，并跟踪导入的引擎模块。
pub fn compile_program(source: &str, modules: &[(&str, &str)]) -> shader_build::Result<()> {
    compile_ray_programs(source, modules, false)
}

/// 编译标准光追程序，并按需附加 PT 的导引、雾和双路径入口。
pub fn compile_ray_programs(
    source: &str,
    modules: &[(&str, &str)],
    path_trace: bool,
) -> shader_build::Result<()> {
    let compiled: Vec<_> = modules
        .iter()
        .copied()
        .filter(|(dir, name)| {
            std::path::Path::new(dir)
                .join(format!("{name}.slang-module"))
                .exists()
        })
        .collect();
    for module in modules.iter().filter(|module| !compiled.contains(module)) {
        println!("cargo:rerun-if-changed={}", module.0);
    }
    let out = shader_build::output_dir(&compiled)?;
    let mut options = vec!["-I", SHADER_DIR, "-emit-spirv-directly"];
    for &(dir, _) in modules {
        options.extend(["-I", dir]);
    }
    println!("cargo:rustc-check-cfg=cfg(shader_debug_info)");
    if shader_build::emits_debug_info() {
        println!("cargo:rustc-cfg=shader_debug_info");
    }
    println!("cargo:rerun-if-changed={SHADER_DIR}");
    let compile = |entry: &str, stage, suffix: &str, options: &[&str]| {
        shader_build::compile_entry(
            &out,
            source,
            entry,
            stage,
            "spirv_1_5",
            options,
            &format!("{entry}{suffix}.spv"),
        )
    };
    compile("closest_hit_main", "closesthit", "", &options)?;
    if path_trace {
        let mut fog = options.clone();
        fog.push("-DVIEW_FOG_PASS=1");
        compile("closest_hit_main", "closesthit", "_fog", &fog)?;
        compile("miss_main", "miss", "_fog", &fog)?;
        let mut guides = options.clone();
        guides.push("-DOPTICAL_GUIDES=1");
        compile("closest_hit_main", "closesthit", "_guides", &guides)?;
        compile("miss_main", "miss", "_guides", &guides)?;
    }
    compile("miss_main", "miss", "", &options)?;
    for (omm, suffix, ser_suffix) in [(false, "", "_ser"), (true, "_omm", "_omm_ser")] {
        if omm {
            options.push(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/shaders/opacity_micromap.slang"
            ));
        }
        compile("any_hit_main", "anyhit", suffix, &options)?;

        if path_trace {
            for (rr, extra) in [(false, "_fog"), (true, "_fog_rr")] {
                let mut fog = options.clone();
                fog.push("-DVIEW_FOG_PASS=1");
                if rr {
                    fog.push("-DRR_COLOR=1");
                }
                compile(
                    "raygen_main",
                    "raygeneration",
                    &format!("{suffix}{extra}"),
                    &fog,
                )?;
            }
            let mut guides = options.clone();
            guides.push("-DOPTICAL_GUIDES=1");
            compile(
                "raygen_main",
                "raygeneration",
                &format!("{suffix}_guides"),
                &guides,
            )?;
        }
        let mut ser = options.clone();
        ser.extend([
            "-DMATERIAL_SER=1",
            "-capability",
            "spvShaderInvocationReorderEXT",
        ]);
        for (name, flags) in [(suffix, &options), (ser_suffix, &ser)] {
            compile("raygen_main", "raygeneration", name, flags)?;
            if path_trace {
                let mut rr = flags.clone();
                rr.push("-DRR_COLOR=1");
                compile("raygen_main", "raygeneration", &format!("{name}_rr"), &rr)?;
                for (output, flags) in [("hdr", flags), ("rr", &rr)] {
                    let mut split = flags.clone();
                    split.push("-DPRIMARY_SPLIT=1");
                    compile(
                        "raygen_main",
                        "raygeneration",
                        &format!("{name}_primary_{output}"),
                        &split,
                    )?;
                }
            }
        }
    }
    Ok(())
}
