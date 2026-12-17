fn main() -> shader_build::Result<()> {
    let out = shader_build::output_dir(&[])?;
    shader_build::compile_entry(
        &out,
        "shaders/render2d.slang",
        "vertex_main",
        "vertex",
        "spirv_1_5",
        &[],
        "vertex.spv",
    )?;
    shader_build::compile_entry(
        &out,
        "shaders/render2d.slang",
        "filtered_main",
        "fragment",
        "spirv_1_5",
        &[],
        "filtered.spv",
    )?;
    shader_build::compile_entry(
        &out,
        "shaders/render2d.slang",
        "jump_box_main",
        "fragment",
        "spirv_1_5",
        &["-DJUMP=1"],
        "jump_box.spv",
    )?;
    for (entry, file, defines) in [
        ("jump_main", "jump.spv", &["-DJUMP=1"] as &[&str]),
        (
            "split_main",
            "bin_split.spv",
            &["-DJUMP=1", "-DDEVICE_BINS=1", "-DRECT_BINS=1"],
        ),
        (
            "rect_main",
            "bin_rect.spv",
            &["-DJUMP=1", "-DDEVICE_BINS=1", "-DRECT_BINS=1"],
        ),
        (
            "bin_count",
            "bin_count.spv",
            &["-DJUMP=1", "-DDEVICE_BINS=1"],
        ),
        ("bin_scan", "bin_scan.spv", &["-DJUMP=1", "-DDEVICE_BINS=1"]),
        (
            "bin_scatter",
            "bin_scatter.spv",
            &["-DJUMP=1", "-DDEVICE_BINS=1"],
        ),
        ("bin_rows", "bin_rows.spv", &["-DJUMP=1", "-DDEVICE_BINS=1"]),
        (
            "jump_main",
            "bin_jump.spv",
            &["-DJUMP=1", "-DDEVICE_BINS=1"],
        ),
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
        (
            "axis_grid_main",
            "axis_grid.spv",
            &["-DGLYPH_GRID=1", "-DAXIS=1"],
        ),
        (
            "axis_project_main",
            "axis_project.spv",
            &["-DGLYPH_GRID=1", "-DAXIS=1", "-DPROJECT=1"],
        ),
        (
            "axis_rows_main",
            "axis_rows.spv",
            &["-DGLYPH_GRID=1", "-DAXIS=1"],
        ),
        (
            "axis_pack_main",
            "axis_pack.spv",
            &["-DGLYPH_GRID=1", "-DAXIS=1", "-DPACK_ROWS=1"],
        ),
        (
            "axis_narrow_main",
            "axis_narrow.spv",
            &["-DGLYPH_GRID=1", "-DAXIS=1", "-DNARROW_ROWS=1"],
        ),
        (
            "axis_stripe_main",
            "axis_stripe.spv",
            &["-DGLYPH_GRID=1", "-DAXIS=1", "-DSTRIPE=1"],
        ),
        (
            "axis_vertical_main",
            "axis_vertical.spv",
            &["-DGLYPH_GRID=1", "-DAXIS=1"],
        ),
        (
            "axis_cell_main",
            "axis_cell.spv",
            &["-DGLYPH_GRID=1", "-DAXIS=1"],
        ),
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
