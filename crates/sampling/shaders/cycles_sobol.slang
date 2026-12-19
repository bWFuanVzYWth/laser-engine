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

/// 只读样本地址。一维和二维域各自置换索引，三维组共享原索引。调用顺序与分支不改变结果。
public struct Sobol {
    private uint index, salt;

    private __init(uint index, uint salt) {
        this.index = index;
        this.salt = salt;
    }

    /// 同帧相邻像素在 Morton 次序上分层。帧号只参与扰乱，不分配时间维。
    public static func realtime(uint2 pixel, uint frame, uint seed) -> Sobol {
        return Sobol(pixel, frame, seed, 1u);
    }

    /// 在固定身份、种子和高字下，低 32 位直接编号，任意前缀不依赖目标 spp。
    public static func progressive(uint identity, uint2 sample_index, uint seed) -> Sobol {
        let key = cycles_hash(identity ^ cycles_hash(seed ^ sample_index.y));
        return Sobol(sample_index.x, key);
    }

    /// 像素的两个坐标均须小于 65536。
    public static func progressive(uint2 pixel, uint2 sample_index, uint seed) -> Sobol {
        return progressive(pixel.x | (pixel.y << 16), sample_index, seed);
    }

    /// 同轮按完整路径编号分层，迭代号只选择扰乱，不把光路编码为二维像素。
    public static func light_path(uint path, uint2 iteration, uint seed) -> Sobol {
        return progressive(iteration.x, uint2(path, iteration.y), seed);
    }

    /// 按宿主选择采样策略。零表示逐像素渐进，一表示实时，更长分组仅用于对照旧序列。
    public static func for_pixel(uint2 pixel, uint2 index, uint seed, uint group_size) -> Sobol {
        if (group_size == 0u)
            return progressive(pixel, index, seed);
        if (group_size == 1u)
            return realtime(pixel, index.x, seed ^ index.y);
        return Sobol(pixel, index.x, seed ^ index.y, group_size);
    }

    /// 旧分组在每个完整组后更换扰乱。count 必须为正，乘积按 32 位截断，长序列可能重放。
    public __init(uint2 pixel, uint sample_index, uint seed, uint count) {
        salt = 0u;
        let block = sample_index / count;
        if (block != 0)
            seed ^= cycles_hash(block);
        index = cycles_morton(pixel, cycles_scene_seed(seed)) * count + sample_index % count;
    }
    /// 返回扰乱后的一维原始位。离散决策直接取高位，避免经过浮点缩放。
    public func sample_bits(uint domain) -> uint {
        let seed = cycles_hash(domain ^ salt);
        let i = sobol_bits::owen_reversed(reversebits(index), seed ^ 0xbff95bfeu);
        return sobol_bits::owen_reversed(i, seed ^ 0x635c77bdu);
    }
    /// 返回指定采样域的一维样本，保留 Cycles 的连续样本序列。
    public func sample_1d(uint domain) -> float {
        return float(sample_bits(domain)) * CYCLES_SCALE;
    }
    /// 返回指定采样域的一对 Sobol 分量。
    public func sample_2d(uint domain) -> float2 {
        let seed = cycles_hash(domain ^ salt);
        let i = sobol_bits::owen_reversed(reversebits(index), seed ^ 0xf8ade99au);
        // 第二维方向数用等价的无表异或展开。
        let pair = uint2(i, sobol_bits::reversed_y(i));
        let seeds = seed ^ uint2(0xe0aaaf76u, 0x94964d4eu);
        return float2(sobol_bits::owen_reversed(pair, seeds)) * CYCLES_SCALE;
    }
    /// 唯一的联合三维组。直接用索引生成前三维，仅分别扰乱坐标。
    /// 同一索引可对 xy 和 z 使用不同身份，仍保留三维分层。不能把它重复用作多个独立域。
    public func bits_3d() -> uint3 {
        let xyz = uint3(index, sobol_bits::reversed_y(index), sobol_bits::reversed_z(index));
        let keys = uint3(cycles_hash(salt), cycles_hash(salt ^ 1u), cycles_hash(salt ^ 2u));
        return sobol_bits::owen_reversed(xyz, keys);
    }
    /// 取联合三维组的连续坐标。
    public func sample_3d() -> float3 {
        return float3(bits_3d()) * CYCLES_SCALE;
    }
};
// 保留原四参数构造与 Cycles Pure 参考序列。
public typedef Sobol CyclesPure;
} // namespace sampling
