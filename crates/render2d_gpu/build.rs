fn main() -> shader_build::Result<()> {
    let out = shader_build::output_dir(&[])?;
    for stage in ["vertex", "fragment"] {
        shader_build::compile_entry(
            &out,
            "shaders/render2d.slang",
            &format!("{stage}_main"),
            stage,
            "spirv_1_5",
            &[],
            &format!("{stage}.spv"),
        )?;
    }
    shader_build::compile_entry(
        &out,
        "shaders/render2d.slang",
        "filtered_main",
        "fragment",
        "spirv_1_5",
        &[],
        "filtered.spv",
    )?;
    for (entry, file, defines) in [
        ("mitchell_main", "mitchell.spv", &[] as &[&str]),
        ("mitchell_main", "rect.spv", &["-DRECT_ONLY=1"]),
        ("path_main", "path.spv", &["-DPATH_ONLY=1"]),
        ("edge_main", "edge.spv", &["-DPATH_ONLY=1", "-DEDGE_ROWS=1"]),
        (
            "path_main",
            "spatial.spv",
            &["-DPATH_ONLY=1", "-DSPATIAL=1"],
        ),
        (
            "edge_main",
            "spatial_edge.spv",
            &["-DPATH_ONLY=1", "-DEDGE_ROWS=1", "-DSPATIAL=1"],
        ),
        ("mitchell_main", "reuse.spv", &["-DREUSE_AREA=1"]),
        (
            "path_main",
            "reuse_path.spv",
            &["-DPATH_ONLY=1", "-DREUSE_AREA=1"],
        ),
        (
            "path_main",
            "reuse_spatial.spv",
            &["-DPATH_ONLY=1", "-DSPATIAL=1", "-DREUSE_AREA=1"],
        ),
        ("glyph_main", "glyph.spv", &["-DGLYPH_GRID=1"]),
        ("glyph_grid_main", "glyph_grid.spv", &["-DGLYPH_GRID=1"]),
        (
            "glyph_gather_main",
            "glyph_gather.spv",
            &["-DGLYPH_GATHER=1"],
        ),
        ("stamp_main", "stamp.spv", &[]),
        ("gather_main", "gather.spv", &[]),
        ("area_main", "area.spv", &[]),
        ("grid_main", "grid.spv", &[]),
    ] {
        shader_build::compile_entry(
            &out,
            "shaders/render2d.slang",
            entry,
            "compute",
            "spirv_1_5",
            defines,
            file,
        )?;
    }
    Ok(())
}
