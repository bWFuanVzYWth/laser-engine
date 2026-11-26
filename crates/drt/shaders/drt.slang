module drt;

import color;

namespace drt {
public func reinhard(input : color::LinearBt709) -> color::LinearBt709 {
    let value = input.value();
    return color::LinearBt709(value / (1.0 + value));
}
} // namespace drt
