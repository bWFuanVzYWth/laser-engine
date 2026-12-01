// RoboCute 来源与 Apache-2.0 许可见 crates/openpbr/assets/NOTICE.md。

#language slang 2026
module subsurface;

namespace openpbr {
namespace kernel {
/// 反射与透射分别分配散射能量的 2/3 与 1/3。
public static const let FULL_PT_SUBSURFACE_ANISOTROPY : float = -1.0 / 3.0;
} // namespace kernel
} // namespace openpbr
