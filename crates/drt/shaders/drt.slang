module drt;
import color;
__exported import drt_clamp;
__exported import drt_reinhard;
__exported import prime_drt;
#include "aces2.slang"

namespace drt {
public func aces2(color::SceneLinearBt709 input) -> color::DisplayLinearBt709 {
    return color::DisplayLinearBt709(aces2(input.components()).value());
}
public func reinhard(color::SceneLinearBt709 input) -> color::DisplayLinearBt709 {
    return color::DisplayLinearBt709(reinhard(input.components()).value());
}
public func clamp(color::SceneLinearBt709 input) -> color::DisplayLinearBt709 {
    return color::DisplayLinearBt709(drt::clamp(input.components()).value());
}
public func prime_drt(color::SceneLinearBt709 input, PrimeDrtParameters parameters)
    -> color::DisplayLinearBt709 {
    return color::DisplayLinearBt709(prime_drt(input.components(), parameters).value());
}
} // namespace drt
