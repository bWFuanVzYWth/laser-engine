// RoboCute 来源与 Apache-2.0 许可见 crates/openpbr/assets/NOTICE.md。
module dispersion;

namespace openpbr {
/// 用 d 线绝对 IOR 和 Abbe 数拟合双项 Cauchy 曲线，波长以 nm 计且须为正。
/// scale=0 关闭色散。调用方分别求两侧介质的 IOR，再取出射侧 / 入射侧。
/// 波长改变几何方向时使用 hero 求射线，并按当前路径密度收缩光谱包。
public func cauchy_ior(float nd, float abbe, float scale, float wavelength_nm) -> float {
    // Fraunhofer F、d、C 线。模型同 RoboCute bsdfs/base/utils.hpp::dispersion_ior。
    const float f2 = 486.1 * 486.1, d2 = 587.6 * 587.6, c2 = 656.3 * 656.3;
    let b = (nd - 1.) * scale / (max(abbe, 0.1) * (1. / f2 - 1. / c2));
    return nd + b * (1. / (wavelength_nm * wavelength_nm) - 1. / d2);
}
} // namespace openpbr
