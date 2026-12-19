// SPDX-FileCopyrightText: 2011-2022 Blender Foundation
// SPDX-License-Identifier: Apache-2.0
// 移植自 Cycles 0dc747e6a92 的 kernel/sample 与 util/hash.h，使用 Cornell 的维度组编号。
// https://github.com/blender/blender/tree/0dc747e6a92/intern/cycles/kernel/sample
implementing sampling;

namespace sampling {
func cycles_hash(uint v) -> uint {
    v = (v ^ (v >> 16)) * 0x21f0aaadu;
    v = (v ^ (v >> 15)) * 0xd35a2d97u;
    return v ^ (v >> 15) ^ 0xe6fe3bebu;
}

func cycles_morton(uint2 p, uint seed) -> uint {
    var v = reversebits((sobol_bits::spread(p.x) << 1) | sobol_bits::spread(p.y));
    v ^= v * 0x3d20adeau;
    v ^= (v >> 1) & (v << 1) & 0x55555555u;
    v += seed;
    v *= (seed >> 16) | 1u;
    v ^= (v >> 1) & (v << 1) & 0x55555555u;
    v ^= v * 0x05526c56u;
    v ^= v * 0x53a22864u;
    return reversebits(v);
}

static const float CYCLES_SCALE = 1.0 / 4294967808.0;

func rotate_left(uint x, uint s) -> uint {
    return (x << s) | (x >> (32u - s));
}
func cycles_scene_seed(uint seed) -> uint {
    var b = 0xdeadbf00u;
    var a = b + seed;
    var c = 0u - rotate_left(b, 14u);
    a = (a ^ c) - rotate_left(c, 11u);
    b = (b ^ a) - rotate_left(a, 25u);
    c = (c ^ b) - rotate_left(b, 16u);
    a = (a ^ c) - rotate_left(c, 4u);
    b = (b ^ a) - rotate_left(a, 14u);
    return (c ^ b) - rotate_left(b, 24u);
}

public struct CyclesPure {
    internal uint index;

    // 一个完整样本组结束后更换扰乱种子，接着累积下一组。
    /// 按像素、样本编号、种子和组大小初始化 Cycles Pure 采样器。
    public __init(uint2 pixel, uint sample_index, uint seed, uint count) {
        let block = sample_index / count;
        if (block != 0)
            seed ^= cycles_hash(block);
        index = cycles_morton(pixel, cycles_scene_seed(seed)) * count + sample_index % count;
    }
    /// 返回扰乱后的一维原始位。离散决策直接取高位，避免经过浮点缩放。
    public func sample_bits(uint domain) -> uint {
        let seed = cycles_hash(domain);
        let i = sobol_bits::owen_reversed(reversebits(index), seed ^ 0xbff95bfeu);
        return sobol_bits::owen_reversed(i, seed ^ 0x635c77bdu);
    }
    /// 返回指定采样域的一维样本，保留 Cycles 的连续样本序列。
    public func sample_1d(uint domain) -> float {
        return float(sample_bits(domain)) * CYCLES_SCALE;
    }
    /// 返回指定采样域的一对 Sobol 分量。
    public func sample_2d(uint domain) -> float2 {
        let seed = cycles_hash(domain);
        let i = sobol_bits::owen_reversed(reversebits(index), seed ^ 0xf8ade99au);
        // 第二维方向数用等价的无表异或展开。
        let pair = uint2(i, sobol_bits::reversed_y(i));
        let seeds = seed ^ uint2(0xe0aaaf76u, 0x94964d4eu);
        return float2(sobol_bits::owen_reversed(pair, seeds)) * CYCLES_SCALE;
    }
};
} // namespace sampling
