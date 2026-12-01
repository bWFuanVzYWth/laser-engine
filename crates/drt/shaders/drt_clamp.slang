module drt_clamp;
import color;
namespace drt {
/// 将线性 BT.709 的各分量钳制到显示范围 [0, 1]。
public func clamp(color::LinearBt709 input) -> color::LinearBt709 {
    return color::LinearBt709(saturate(input.value()));
}
} // namespace drt
