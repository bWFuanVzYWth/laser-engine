// FastOwen 源自 PBRT-v4，采用 Apache-2.0 许可。
// Copyright (c) 1998-2020 Matt Pharr, Wenzel Jakob, and Greg Humphreys.
// 许可全文见 ../LICENSES/pbrt-Apache-2.0.txt。

/// Cycles Pure 使用的无状态整数原语；不分配采样域、维度或随机身份。
implementing sampling;

namespace sampling::sobol_bits {
/// 将低 16 位依次展开到偶数位。
public func spread(value : uint) -> uint {
    var value = value;
    value &= 0xffffu;
    value = (value | (value << 8)) & 0x00ff00ffu;
    value = (value | (value << 4)) & 0x0f0f0f0fu;
    value = (value | (value << 2)) & 0x33333333u;
    return (value | (value << 1)) & 0x55555555u;
}

/// 计算位反序表示的第二维 Sobol 坐标。
public func reversed_y(value : uint) -> uint {
    var value = value;
    value ^= (value >> 1) & 0x55555555u;
    value ^= (value >> 2) & 0x33333333u;
    value ^= (value >> 4) & 0x0f0f0f0fu;
    value ^= (value >> 8) & 0x00ff00ffu;
    value ^= value >> 16;
    return value;
}

// 第三维的方向多项式满足 D[n+2k] = D[n+k] + (1+x^(2k))D[n]，k 为 2 的幂。
// 四段系数 A,B,C,D 可合并成两组 (A^C^D,B^C) 与 (C^D,D)，后者左移 2k。
// 两个掩码分别并行完成 B^C、C^D，再把新的 C 合入 A。
uint fold_z(uint bits, uint k, uint mask) {
    bits ^= (bits >> k) & ((mask << k) | (mask << (2 * k)));
    return bits ^ ((bits >> (2 * k)) & mask);
}

/// 位反序表示的第三维 Sobol 坐标。最后一级应用基列 1 和 1+x。
public func reversed_z(uint bits) -> uint {
    bits = fold_z(bits, 8, 0x000000ffu);
    bits = fold_z(bits, 4, 0x000f000fu);
    bits = fold_z(bits, 2, 0x03030303u);
    bits = fold_z(bits, 1, 0x11111111u);
    return bits ^ ((bits >> 1) & 0x55555555u);
}

/// 按种子扰乱位反序坐标，再反转位序。
public func owen_reversed<let N : int>(value : vector<uint, N>, seed : vector<uint, N>)
    -> vector<uint, N> {
    var value = value;
    value ^= value * 0x3d20adeau;
    value += seed;
    value *= (seed >> 16) | 1u;
    value ^= value * 0x05526c56u;
    value ^= value * 0x53a22864u;
    return reversebits(value);
}
/// 一维调用与二维扰乱使用相同的整数序列。
public func owen_reversed(value : uint, seed : uint) -> uint {
    return owen_reversed<1>(value, seed).x;
}
} // namespace sampling::sobol_bits
