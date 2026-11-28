module drt;

import color;
#include "aces2.slang"

namespace drt {
/// 将线性 BT.709 的各分量钳制到显示范围 [0, 1]。
public func clamp(color::LinearBt709 input) -> color::LinearBt709 {
    return color::LinearBt709(saturate(input.value()));
}

// Reinhard 等 (2002) 的全局曲线 L/(1+L) 原用于已缩放的亮度；这里逐 RGB 分量应用。
// https://doi.org/10.1145/566570.566575
/// 对线性 BT.709 的各通道应用 Reinhard 色调映射。
public func reinhard(input : color::LinearBt709) -> color::LinearBt709 {
    let value = input.value();
    return color::LinearBt709(value / (1.0 + value));
}
} // namespace drt
