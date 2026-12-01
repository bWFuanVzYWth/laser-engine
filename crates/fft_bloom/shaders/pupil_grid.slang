// SPDX-License-Identifier: GPL-3.0-only
/// 制核各阶段共用的标量与二维区间，对应 Rust 的 OpticalGrid。
module pupil_grid;
public enum PupilKind : uint {
    radial,
    mask_composite,
    mask_native
};
public struct OpticalGrid {
    public PupilKind kind;
    public uint side;
    public uint node_count;
    public uint dust_count;
    public uint fiber_count;
    public float dust_transmission;
    public uint raster_radius;
    public float density;
    public uint2 extent;
    public uint fft_side;
    public uint sampling;
    public int2 origin;
    public uint2 cells;
    public uint2 screen;
    public uint2 end_screen;
    public int first_fft_row;
    public uint fft_rows;
    public uint2 unused;
};
