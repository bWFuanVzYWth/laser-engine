// SPDX-License-Identifier: GPL-3.0-only
module atmosphere_view_fog;
import atmosphere_spectrum;
namespace atmosphere {
/// 32 B 原生八波段记录：共享指数的八个非负 half 辐亮度，以及八个 half 光学深度。
/// 辐亮度符号位保存共享的 f32 指数，避免暗光下单独节点下溢；tau 最后符号位编码天空。
public struct ViewFog {
    public Spectrum light, tau;
    public bool sky;
};
/// Guide 阶段的真实首交深度；不是 RR 折射／镜面展开后的虚拟深度。
public struct ViewDepth {
    public float distance;
    public bool sky;
};
/// Guide 先借用记录第二项发布真实深度，Fog 消费后将整份记录转为八波段输运。
public func store_view_depth(records : uint4 *, index : uint, v : ViewDepth) {
    records[2 * index + 1] = uint4(asuint(v.distance), uint(v.sky), 0, 0);
}
/// 仅在同帧 Guide 发布并完成阶段内存依赖后调用。
public func load_view_depth(records : uint4 *, index : uint) -> ViewDepth {
    let v = records[2 * index + 1];
    return {asfloat(v.x), v.y != 0};
}
/// 将两个 f32 编码为同一 uint 的低／高 half 位。
public func pack_pair(v : float2) -> uint {
    // GLSL.std450 打包不要求设备启用 Float16 / Int16 算术能力。
    return packHalf2x16(v);
}
/// 仅用普通浮点指令展开两个 half，不启用半精度算术。
public func unpack_pair(v : uint) -> float2 {
    return unpackHalf2x16ToFloat(v);
}
/// 保持 low.xy / low.zw / high.xy / high.zw 的稳定波段顺序。
public func pack_spectrum(v : Spectrum) -> uint4 {
    return uint4(pack_pair(v.low.xy), pack_pair(v.low.zw), pack_pair(v.high.xy),
                 pack_pair(v.high.zw));
}
/// 展开四个紧凑字中的八个原生波段。
public func unpack_spectrum(v : uint4) -> Spectrum {
    return {float4(unpack_pair(v.x), unpack_pair(v.y)), float4(unpack_pair(v.z), unpack_pair(v.w))};
}
// 非负谱的八个 half 符号位不承载颜色，用来保存一个 f32 指数；记录仍为 16 B。
func pack_radiance(v : Spectrum) -> uint4 {
    let peak = max(max(max(v.low.x, v.low.y), max(v.low.z, v.low.w)),
                   max(max(v.high.x, v.high.y), max(v.high.z, v.high.w)));
    let exponent = peak > 0. ? max((asuint(peak) >> 23) & 255u, 1u) : 127u;
    let scale = exp2(127. - float(exponent));
    Spectrum normalized = {v.low * scale, v.high * scale};
    let packed = pack_spectrum(normalized);
    let pairs = uint4(exponent, exponent >> 2, exponent >> 4, exponent >> 6);
    return packed | ((pairs & 1u) << 15) | ((pairs & 2u) << 30);
}
func unpack_radiance(v : uint4) -> Spectrum {
    let pairs = ((v >> 15) & 1u) | ((v >> 30) & 2u);
    let exponent = pairs.x | (pairs.y << 2) | (pairs.z << 4) | (pairs.w << 6);
    let normalized = unpack_spectrum(v & 0x7fff7fffu);
    let scale = exp2(float(exponent) - 127.);
    return {normalized.low * scale, normalized.high * scale};
}
/// 每个输入像素两个 uint4；按左上原点保存，与 PT／RR 的像素编号一致。
public func store_view_fog(records : uint4 *, index : uint, v : ViewFog) {
    records[2 * index] = pack_radiance(v.light);
    var tau = pack_spectrum(v.tau);
    tau.w = (tau.w & 0x7fffffffu) | (v.sky ? 0x80000000u : 0u);
    records[2 * index + 1] = tau;
}
/// 只展开本像素，调用后资源借用不跨 PT 的表面或阴影阶段。
public func load_view_fog(records : uint4 *, index : uint) -> ViewFog {
    var tau = records[2 * index + 1];
    let sky = (tau.w & 0x80000000u) != 0;
    tau.w &= 0x7fffffffu;
    return {unpack_radiance(records[2 * index]), unpack_spectrum(tau), sky};
}
} // namespace atmosphere
