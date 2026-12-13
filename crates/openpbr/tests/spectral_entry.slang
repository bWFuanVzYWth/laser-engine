module spectral_entry;
import spectral;
import rgb_spectrum;
import fixture;

[[vk::binding(4, 0)]]
var coefficients : Texture3D<float4>;
[[vk::binding(5, 0)]]
var d65 : Texture2D<float>;
[[vk::binding(6, 0)]]
var spectrum_sampler : SamplerState;

// 只读归一化坐标，隔离硬件过滤精度和系数量化。
/// 给坐标回归测试返回硬件过滤前的采样点。
public struct Coordinates : color::spectrum::IRgbSpectrumLut {
    /// 原样返回采样位置。
    public func coefficients(uvw : float3) -> float3 {
        return uvw;
    }
    /// 此测试只评估反射率。
    public func illuminant(nm : float) -> float {
        return 1.;
    }
};

[shader("compute")][numthreads(64, 1, 1)] func main(uint3 id : SV_DispatchThreadID) -> void {
    var c : Case;
    if (!read_case(id.x, c))
        return;
    if (c.u.w == 20.) {
        let uvw =
            color::spectrum::reflectance_coefficients(Coordinates(), float3(c.view.x, 0., 0.));
        store(id.x, 0, float4(uvw, 0.));
        store_status(id.x);
        return;
    }
    let nm : float3 = float3(420.0, 550.0, 720.0);
    let lut : color::spectrum::RgbSpectrumLut = {coefficients, d65, spectrum_sampler};
    let material = openpbr::reconstruct_material(lut, c.material, nm);
    let incident = openpbr::reconstruct_medium(lut, c.incident, nm);
    let transmitted = openpbr::reconstruct_medium(lut, c.transmitted, nm);
    if (c.u.w == 6.0) {
        store(id.x, 0, material.material.base_roughness);
        store(id.x, 1, float4(material.material.subsurface_albedo(), 0.0));
        store_status(id.x);
        store(id.x, 3, transmitted.values);
        store(id.x, 4,
              float4(color::spectrum::emission(lut, c.material.base_roughness.xyz * 4.0, nm), 0.0));
        return;
    }
    let energy = energy_lut();
    let s = openpbr::sample_spectral(energy, material, float3(0, 0, 1), c.view.xyz, c.u.xyz,
                                     incident, transmitted);
    let e = openpbr::evaluate_spectral(energy, material, float3(0, 0, 1), c.view.xyz, s.direction,
                                       incident, transmitted);
    store_sample(
        id.x, s, e,
        uint(openpbr::is_discrete_only(material.material, incident.values, transmitted.values)));
}
