implementing sampling;

namespace sampling {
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

    public func sample_1d(stream : uint, bounce : uint) -> float {
        let bits = pcg4d(path ^ uint4(stream, bounce, 1, 0));
        return float(bits.x >> 8) * (1.0 / 16777216.0);
    }

    public func sample_2d(stream : uint, bounce : uint) -> float2 {
        let bits = pcg4d(path ^ uint4(stream, bounce, 2, 0));
        return float2(bits.xy >> 8) * (1.0 / 16777216.0);
    }
}

public func
pcg4d_sampler(pixel : uint2, sample_index : uint2, seed : uint) -> Pcg4dSampler {
    let address = uint4(pixel, sample_index) ^ uint4(seed, 0, 0, 0);
    let sampler : Pcg4dSampler = {pcg4d(address)};
    return sampler;
}
} // namespace sampling
