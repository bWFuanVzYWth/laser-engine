// SPDX-License-Identifier: GPL-3.0-only
module atmosphere_view_fog;
import atmosphere_spectrum;
namespace atmosphere {
/// 64 B 原生八波段 FP32 辐亮度与光学深度，不量化；tau 最后符号位编码天空。
public struct ViewFog {
    public Spectrum light, tau;
    public bool sky;
};
/// Guide 阶段的真实首交深度；不是 RR 折射／镜面展开后的虚拟深度。
public struct ViewDepth {
    public float distance;
    public bool sky;
};
/// Guide 借用 tau.low 发布真实深度；Fog 消费后覆写整份记录。
public func store_view_depth(records : uint4 *, index : uint, v : ViewDepth) {
    records[4 * index + 2] = uint4(asuint(v.distance), uint(v.sky), 0, 0);
}
/// 仅在同帧 Guide 发布并完成阶段内存依赖后调用。
public func load_view_depth(records : uint4 *, index : uint) -> ViewDepth {
    let v = records[4 * index + 2];
    return {asfloat(v.x), v.y != 0};
}
/// 每个输入像素四个 uint4；按左上原点保存，与 PT／RR 的像素编号一致。
public func store_view_fog(records : uint4 *, index : uint, v : ViewFog) {
    records[4 * index] = asuint(v.light.low);
    records[4 * index + 1] = asuint(v.light.high);
    records[4 * index + 2] = asuint(v.tau.low);
    var tau = asuint(v.tau.high);
    tau.w = (tau.w & 0x7fffffffu) | (v.sky ? 0x80000000u : 0u);
    records[4 * index + 3] = tau;
}
/// 完整恢复本像素的 FP32 光谱，调用后借用不跨 PT 的表面或阴影阶段。
public func load_view_fog(records : uint4 *, index : uint) -> ViewFog {
    var tau = records[4 * index + 3];
    let sky = (tau.w & 0x80000000u) != 0;
    tau.w &= 0x7fffffffu;
    return {{asfloat(records[4 * index]), asfloat(records[4 * index + 1])},
            {asfloat(records[4 * index + 2]), asfloat(tau)},
            sky};
}
} // namespace atmosphere
