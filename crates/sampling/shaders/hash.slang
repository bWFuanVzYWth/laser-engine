implementing sampling;

namespace sampling {
// 对照 Jarzynski 与 Olano 的 pcg4d：本变体的乘加读取同一轮旧向量，混合项也不同。
// 原论文的统计结果不能直接用于此变体。https://jcgt.org/published/0009/03/02/
/// 使用 PCG4D 混合四个 32 位无符号整数。
public func pcg4d(msg : uint4) -> uint4 {
    var v = msg * 1664525u + 1013904223u;
    v += v.yzwx * v.zwxy;
    v ^= v >> 16u;
    v += v.yzwx * v.zwxy;
    return v;
}
// 同一路径的像素、样本编号和种子只混合一次，每次采样再混入用途与反弹编号。
public struct Pcg4dSampler {
    public uint4 path;

    /// 按随机流和反弹编号生成半开区间 [0, 1) 内的样本。
    public func sample_1d(stream : uint, bounce : uint) -> float {
        let bits = pcg4d(path ^ uint4(stream, bounce, 1, 0));
        return float(bits.x >> 8) * (1.0 / 16777216.0);
    }

    /// 按随机流和反弹编号生成单位正方形内的样本。
    public func sample_2d(stream : uint, bounce : uint) -> float2 {
        let bits = pcg4d(path ^ uint4(stream, bounce, 2, 0));
        return float2(bits.xy >> 8) * (1.0 / 16777216.0);
    }
}

/// 用像素、64 位样本编号和种子确定路径的随机状态。
public func pcg4d_sampler(pixel : uint2, sample_index : uint2, seed : uint) -> Pcg4dSampler {
    let address = uint4(pixel, sample_index) ^ uint4(seed, 0, 0, 0);
    let sampler : Pcg4dSampler = {pcg4d(address)};
    return sampler;
}
} // namespace sampling
