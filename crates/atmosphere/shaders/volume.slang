// SPDX-License-Identifier: GPL-3.0-only
/// Earth/balanced 源项查询；与运行时求解器共享完整多重散射场和太阳轴手动插值。
module atmosphere_volume;
import math;
import atmosphere_parameters;
import atmosphere_sampling;
namespace atmosphere {
static const uint SOURCE_SUN_COLUMNS = 4;
public struct IndirectRayGeometry {
    public var ray_sun_cosine : float;
    public var ray_sun_sine_squared : float;
    public var phase_coordinate : float;
};
public struct ScatteringSource {
    public var solar_phase_weighted : float4;
    public var rayleigh_scattering : float4;
    public var normalization_scattering : float4;
};
public struct MediumProfileInterval {
    public var lower_offset : uint;
    public var upper_offset : uint;
    public var fraction : float;
};
public struct PhaseInterval {
    public var lower_node : uint;
    public var fraction : float;
};
/// 球层内的主视线段，距离单位 km；空段满足 end<=entry。
public struct ViewInterval {
    public float entry, end;
};
/// 与 SkyView 共用球形边界；支持从大气外进入，显式场景深度和视距均由 limit_km 限定。
public func view_interval(p : Params, direction : float3, limit_km : float) -> ViewInterval {
    let h = p.observer_height_km;
    let radius = p.planet_radius_km + h;
    var entry = 0.;
    var height = h;
    var mu = direction.y;
    if (h > p.atmosphere_height_km) {
        let b = radius * mu;
        let c =
            (h - p.atmosphere_height_km) * (radius + p.planet_radius_km + p.atmosphere_height_km);
        let disc = b * b - c;
        if (b >= 0. || disc <= 0.)
            return {0., 0.};
        let root = sqrt(disc);
        entry = c / (-b + root);
        height = p.atmosphere_height_km;
        mu = -root / (p.planet_radius_km + height);
    }
    return {entry, min(limit_km, entry + boundary(p, height, mu, ground(p, height, mu)))};
}
/// 一个均匀距离样本的四波段入射积分估计，以及确定求积的整段光学深度。
public struct ViewTransport {
    public float4 light, tau;
};
/// 资源均由同一组物理求解持有；只读借用，不拥有设备或纹理。
/// 所有散射阶均保留；视线雾对直接与多重散射源项使用同一场景可见性。
public struct VolumeField {
    public Params p;
    public StructuredBuffer<float4> data;
    public Texture2D<float4> tau_read;
    public Texture3D<float4> source_read;
    public Texture2D<float4> mean_read;
    public Texture2D<float4> high_read;
    public SamplerState linear_sampler;
    /// 前向相函数节点的三次根坐标；cosine 已限定在 [-1,1]。
    public func phase_power(cosine : float) -> float {
        return pow(max((1.0 - cosine) * 0.5, 0.0), 1.0 / 3.0);
    }
    /// 混合角度与三次根坐标，参数来自同一相函数标定。
    public func phase_coord(cosine : float, power : float) -> float {
        let phase_blend = p.phase_blend_weight;
        return phase_blend * acos(cosine) * math::FRAC_1_PI + (1.0 - phase_blend) * power;
    }
    /// 固定太阳节点内做 phase/cone/height 硬件三线性过滤，太阳轴保持手动插值。
    public func shape(height_coordinate : float, sun_index : uint, uv : float2) -> float4 {
        let pixel = float3(uv.x * float(p.phase_node_count - 1u),
                           float((sun_index % SOURCE_SUN_COLUMNS) * p.cone_node_count) +
                               uv.y * float(p.cone_node_count - 1u),
                           float((sun_index / SOURCE_SUN_COLUMNS) * p.source_height_count) +
                               height_coordinate) +
                    0.5;
        return source_read.SampleLevel(
            linear_sampler,
            pixel / float3(p.phase_node_count, SOURCE_SUN_COLUMNS * p.cone_node_count,
                           ((p.sun_state_count + SOURCE_SUN_COLUMNS - 1u) / SOURCE_SUN_COLUMNS) *
                               p.source_height_count),
            0.0);
    }
    /// 读取高度和太阳节点的对数平均源项。
    public func log_mean(height_index : uint, sun_index : uint) -> float4 {
        return mean_read.Load(int3(int2(int(sun_index), int(height_index)), 0));
    }
    /// 高空角分布的四项归一化基；三个输入为同一几何的方向余弦。
    public func high_basis(radial_cosine : float, sun_radial_cosine : float, ray_sun_cosine : float)
        -> float4 {
        let clamped_radial_cosine = clamp(radial_cosine, -1.0, 1.0);
        let tangent_radius = sqrt(max(1.0 - clamped_radial_cosine * clamped_radial_cosine, 0.0));

        let tangent_component =
            clamp((ray_sun_cosine - clamped_radial_cosine * sun_radial_cosine) /
                      sqrt(max(1.0 - sun_radial_cosine * sun_radial_cosine, 1e-20)),
                  -tangent_radius, tangent_radius);
        return float4(1.0, clamped_radial_cosine * clamped_radial_cosine,
                      tangent_component * tangent_component,
                      clamped_radial_cosine * tangent_component);
    }
    /// 读取高空有理形状拟合，保留所有高空节点。
    public func high_shape(height_index : uint, sun_index : uint, basis : float4) -> float4 {
        let pixel = int2(int(sun_index * 5u), int(height_index + 1u - p.low_height_count));
        var numerator = high_read.Load(int3(pixel, 0));
        numerator = fma(high_read.Load(int3(pixel + int2(1, 0), 0)), basis.y, numerator);
        numerator = fma(high_read.Load(int3(pixel + int2(2, 0), 0)), basis.z, numerator);
        numerator = fma(high_read.Load(int3(pixel + int2(3, 0), 0)), basis.w, numerator);
        let denominator = dot(high_read.Load(int3(pixel + int2(4, 0), 0)), basis);
        return numerator / max(denominator, 1e-20);
    }
    /// 判断当前高度是否使用同一求解器的高空角分布。
    public func use_high_shape(height_km : float) -> bool {
        return height_km >= 35.0 && p.low_height_count < p.source_height_count;
    }
    /// 按原四维布局查询完整间接源项；高度和太阳节点均按各自坐标插值。
    public func indirect(height_km : float, radial_cosine : float, sun_radial_cosine : float,
                         angle : IndirectRayGeometry, rayleigh_scattering : float4,
                         normalization_scattering : float4) -> float4 {
        var lower_height_index = 0u;
        var upper_height_index = p.source_height_count - 1u;
        while (upper_height_index - lower_height_index > 1u) {
            let middle_height_index = (lower_height_index + upper_height_index) / 2u;
            if (data[middle_height_index].x <= height_km) {
                lower_height_index = middle_height_index;
            } else {
                upper_height_index = middle_height_index;
            }
        }
        let lower_height_km = data[lower_height_index].x;
        let upper_height_km = data[upper_height_index].x;
        let height_fraction =
            clamp((height_km - lower_height_km) / (upper_height_km - lower_height_km), 0.0, 1.0);
        let elevation = asin(clamp(sun_radial_cosine, -1.0, 1.0));
        let lower_sun_coordinate =
            solar_layer(lower_height_index, elevation) * float(p.sun_state_count - 1u);
        let upper_sun_coordinate =
            solar_layer(upper_height_index, elevation) * float(p.sun_state_count - 1u);
        let lower_sun_index = min(uint(lower_sun_coordinate), p.sun_state_count - 2u);
        let upper_sun_index = min(uint(upper_sun_coordinate), p.sun_state_count - 2u);
        let lower_sun_fraction = lower_sun_coordinate - float(lower_sun_index);
        let upper_sun_fraction = upper_sun_coordinate - float(upper_sun_index);
        let brightness =
            exp(lerp(lerp(log_mean(lower_height_index, lower_sun_index),
                          log_mean(lower_height_index, lower_sun_index + 1u), lower_sun_fraction),
                     lerp(log_mean(upper_height_index, upper_sun_index),
                          log_mean(upper_height_index, upper_sun_index + 1u), upper_sun_fraction),
                     height_fraction));
        if (use_high_shape(height_km)) {
            let basis = high_basis(radial_cosine, sun_radial_cosine, angle.ray_sun_cosine);
            let source_shape =
                lerp(lerp(high_shape(lower_height_index, lower_sun_index, basis),
                          high_shape(lower_height_index, lower_sun_index + 1u, basis),
                          lower_sun_fraction),
                     lerp(high_shape(upper_height_index, upper_sun_index, basis),
                          high_shape(upper_height_index, upper_sun_index + 1u, basis),
                          upper_sun_fraction),
                     height_fraction);
            return max(source_shape * brightness * rayleigh_scattering, float4(0.0));
        }
        let cone_cosine = clamp(
            (radial_cosine - sun_radial_cosine * angle.ray_sun_cosine) /
                sqrt(max((1.0 - sun_radial_cosine * sun_radial_cosine) * angle.ray_sun_sine_squared,
                         1e-20)),
            -1.0, 1.0);
        let cone_coordinate = (1.0 - cone_cosine) * 0.5;
        let warped = cone_coordinate + p.cone_warp * cone_coordinate * (1.0 - cone_coordinate) *
                                           (2.0 * cone_coordinate - 1.0);
        let angular_coordinate = float2(angle.phase_coordinate, warped);
        var source_shape : float4;
        if (lower_sun_index == upper_sun_index) {
            // 两层的太阳映射不同。按太阳权重重新分配高度权重，保持原四维插值等价。
            let lower_weight = (1.0 - height_fraction) * (1.0 - lower_sun_fraction);
            let upper_weight = height_fraction * (1.0 - upper_sun_fraction);
            let first_weight = lower_weight + upper_weight;
            let second_weight =
                (1.0 - height_fraction) * lower_sun_fraction + height_fraction * upper_sun_fraction;
            let first_height = float(lower_height_index) + upper_weight / max(first_weight, 1e-20);
            let second_height = float(lower_height_index) +
                                height_fraction * upper_sun_fraction / max(second_weight, 1e-20);
            source_shape =
                first_weight * shape(first_height, lower_sun_index, angular_coordinate) +
                second_weight * shape(second_height, lower_sun_index + 1u, angular_coordinate);
        } else {
            source_shape = lerp(
                lerp(shape(float(lower_height_index), lower_sun_index, angular_coordinate),
                     shape(float(lower_height_index), lower_sun_index + 1u, angular_coordinate),
                     lower_sun_fraction),
                lerp(shape(float(upper_height_index), upper_sun_index, angular_coordinate),
                     shape(float(upper_height_index), upper_sun_index + 1u, angular_coordinate),
                     upper_sun_fraction),
                height_fraction);
        }
        return max(source_shape * brightness * normalization_scattering, float4(0.0));
    }
    /// 使用当前高度的太阳仰角标定，返回归一化太阳轴坐标。
    public func solar_layer(layer : uint, e : float) -> float {
        let offset = p.solar_node_offset + 4u * layer;
        let base = data[offset];
        let d = max((0.5 * math::PI) - e, 0.0);
        var y = base.x * e + base.y - base.z * sqrt(d / (d + 0.0872664626));
        for (var j = 1u; j <= 3u; j++) {
            let c = data[offset + j];
            let x = e - c.x;
            y += c.z * x / (abs(x) + c.y);
        }
        return clamp(y, 0.0, 1.0);
    }
    /// 在完整物理剖面中定位高度，返回可供多种系数共同复用的区间。
    public func medium_profile_interval(height_km : float) -> MediumProfileInterval {
        var lower_index = 0u;
        var upper_index = p.profile_height_count - 1u;
        while (upper_index - lower_index > 1u) {
            let middle_index = (lower_index + upper_index) / 2u;
            if (data[p.profile_offset + 7u * middle_index].x <= height_km) {
                lower_index = middle_index;
            } else {
                upper_index = middle_index;
            }
        }
        let lower_offset = p.profile_offset + lower_index * 7u;
        let upper_offset = p.profile_offset + upper_index * 7u;
        let height_fraction = clamp((height_km - data[lower_offset].x) /
                                        (data[upper_offset].x - data[lower_offset].x),
                                    0.0, 1.0);
        return {lower_offset, upper_offset, height_fraction};
    }
    /// 从同一剖面区间插值四波段总消光系数，单位 km^-1。
    public func extinction_at_interval(stencil : MediumProfileInterval) -> float4 {
        return lerp(data[stencil.lower_offset + 1u], data[stencil.upper_offset + 1u],
                    stencil.fraction);
    }
    /// 同一剖面下的相位加权太阳散射及间接源项归一化系数。
    public func scattering_source_coefficients<let multiple_scattering : bool>(
        height_km : float, stencil : MediumProfileInterval, phase : float4[5]) -> ScatteringSource {
        var result : ScatteringSource;
        result.rayleigh_scattering = lerp(data[stencil.lower_offset + 2u],
                                          data[stencil.upper_offset + 2u], stencil.fraction);
        result.solar_phase_weighted = result.rayleigh_scattering * phase[0];
        result.normalization_scattering = result.rayleigh_scattering;
        let total_scattering = multiple_scattering && !use_high_shape(height_km);
        for (var j = 1u; j < 5u; j++) {
            let scattering = lerp(data[stencil.lower_offset + 2u + j],
                                  data[stencil.upper_offset + 2u + j], stencil.fraction);
            result.solar_phase_weighted += scattering * phase[j];
            if (total_scattering)
                result.normalization_scattering += scattering;
        }
        return result;
    }
    /// 由散射夹角定位相函数采样区间。
    public func phase_interval(scattering_cosine : float) -> PhaseInterval {
        return phase_interval_from_power(phase_power(scattering_cosine));
    }
    /// 由三次根角坐标定位相函数采样区间。
    public func phase_interval_from_power(phase_power_coordinate : float) -> PhaseInterval {
        let x = clamp(phase_power_coordinate * 1024.0 - 0.5, 0.0, 1023.0);
        let i = min(uint(x), 1022u);
        return PhaseInterval(i, x - float(i));
    }
    /// 读取当前气溶胶组分的四波段相函数。
    public func tabulated_phase(stencil : PhaseInterval, species : uint) -> float4 {
        let offset = p.phase_offset + species * 1024u + stencil.lower_node;
        return lerp(data[offset], data[offset + 1u], stencil.fraction);
    }
    /// 当前高度向太阳的谱透射，行星遮挡由同一球层模型处理。
    public func solar_transmittance(height_km : float, mu : float) -> float4 {
        return sun_transmittance(p, tau_read, linear_sampler, height_km, mu);
    }
    /// 四点 Gauss-Legendre 光学深度；只查询同一物理剖面的消光，不进行随机消光估计。
    public func optical_depth(ray : RadialRay, start : float, end : float) -> float4 {
        static const float nodes[4] = {0.0694318442, 0.3300094782, 0.6699905218, 0.9305681558};
        static const float weights[4] = {0.1739274226, 0.3260725774, 0.3260725774, 0.1739274226};
        var tau = float4(0.);
        [unroll] for (uint i = 0; i < 4; ++i) {
            let h = height_at(ray, lerp(start, end, nodes[i]));
            tau += weights[i] * extinction_at_interval(medium_profile_interval(h));
        }
        return max(tau * max(end - start, 0.), 0.);
    }
    /// V 同时调制直接与完整多重散射源项；遮挡点只保留消光，避免晴空 LUT 向洞穴漏光。
    /// 天空返回被遮挡的完整近场积分，供已有 SkyView 扣除。
    /// u 在 (0,1) 内均匀；单点散射用区间长度除以采样密度，不假定介质均匀。
    public func view_transport(direction : float3, sun : float3, interval : ViewInterval, u : float,
                               visibility : float, sky : bool) -> ViewTransport {
        let radial = radial_ray(p, p.observer_height_km, direction.y);
        ViewTransport result;
        result.light = 0.;
        result.tau = sky ? float4(0.) : optical_depth(radial, interval.entry, interval.end);
        let weight = sky ? 1. - visibility : visibility;
        if (weight <= 0.)
            return result;
        let distance = lerp(interval.entry, interval.end, u);
        let h = height_at(radial, distance);
        let radius = p.planet_radius_km + p.observer_height_km;
        let inverse_radius = 1. / (p.planet_radius_km + h);
        let nu = clamp(dot(direction, sun), -1., 1.);
        let mu = (radius * direction.y + distance) * inverse_radius;
        let mus = (radius * sun.y + nu * distance) * inverse_radius;
        let power = phase_power(nu);
        let phase_stencil = phase_interval_from_power(power);
        float4 phases[5];
        phases[0] = float4((3. / (16. * math::PI)) * (1. + nu * nu));
        [unroll] for (uint i = 0; i < 4; ++i) phases[i + 1] = tabulated_phase(phase_stencil, i);
        let profile = medium_profile_interval(h);
        let c = scattering_source_coefficients<true>(h, profile, phases);
        let direct =
            c.solar_phase_weighted * solar_transmittance(h, mus) * p.solar_irradiance_spectrum;
        let angle = IndirectRayGeometry(nu, 1. - nu * nu, phase_coord(nu, power));
        let source =
            direct + indirect(h, mu, mus, angle, c.rayleigh_scattering, c.normalization_scattering);
        result.light = exp(-optical_depth(radial, interval.entry, distance)) * source * weight *
                       (interval.end - interval.entry);
        return result;
    }
};
} // namespace atmosphere
