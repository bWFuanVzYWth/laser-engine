// SPDX-FileCopyrightText: Copyright (c) 2026 linlin
// SPDX-License-Identifier: GPL-3.0-only AND Apache-2.0
/// 底层与金属按覆盖率混合，提案按各分量的方向能量归一化。
module closure_mixture;
import closure_contracts;
import closure_reflection;
import contract_flags;
import math_spectrum;
import opaque_lobes;
import service_conversion;
import contract_sample;
import opaque_state;
import math_microfacet_energy;

namespace openpbr {
namespace closure {
public struct BaseClosure<Base : IBase> : IClosure {
    public static func has_delta() -> bool {
        return false;
    }
    public typedef Base.State State;
    public static func prepare<EnergyLut : IEnergyLut>(energy : EnergyLut,
                                                       material : openpbr::Material, wi : float3,
                                                       incident : float) -> State {
        return Base.prepare(material);
    }
    static func has_energy(wi : float3, state : State) -> bool {
        let energy = Base.energy(wi, state);
        return (energy.x > 0) | (energy.y > 0) | (energy.z > 0);
    }
    public static func evaluate(wi : float3, wo : float3, state : State) -> LocalEvaluation {
        var evaluated : LocalEvaluation = Base.evaluate(wi, wo, state);
        if (!has_energy(wi, state))
            evaluated.pdf = 0;
        return evaluated;
    }
    public static func sample(wi : float3, random : float3, state : State) -> Proposal {
        return has_energy(wi, state) ? Base.sample(wi, random, state) : kernel::empty_proposal();
    }
    public static func delta_response(wi : float3, state : State) -> float3 {
        return 0;
    }
    public static func delta_pdf(state : State) -> float {
        return 0;
    }
    public static func marginal_flags(state : State) -> bool {
        return false;
    }
    public static func marginal_required(state : State) -> bool {
        return Base.marginal_required();
    }
};
// 与通用闭包采用相同的 GGX 方向能量和介电界面 IOR。
func metal_proposal<EnergyLut : IEnergyLut>(energy : EnergyLut, material : Material, wi : float3,
                                            incident : float) -> kernel::MixState {
    let roughness = material.base_roughness.w;
    let mf : kernel::Microfacet = {float2(roughness * roughness)};
    let ab = kernel::microfacet_directional_albedo_coefficients<true>(mf, wi.z);
    let ess = roughness * roughness < 1e-4 ? 1.0 : (ab.x + ab.y);
    let f0 = material.base_roughness.xyz;
    let metal = (f0 * ab.x + ab.y) * (1 + f0 * ((1 - ess) / ess));
    let R =
        kernel::dielectric_energy<false, false, false, true>(
            energy, mf, wi.z, kernel::ior_adjustment(material.surface.x / incident, 1.), roughness)
            .z;
    let base = lerp(f0, material.subsurface_albedo(), material.surface.z);
    return kernel::make_mix_state(material.surface.y, R + (1 - R) * base, metal);
}

public struct MetalBlendState<Dielectric : IClosure, Metal : IClosure> {
    public var dielectric : Dielectric.State;
    public var conductor : Metal.State;
    public var metalness : float;
    public var proposal : kernel::MixState;
};
public struct MetalBlend<Dielectric : IClosure, Metal : IClosure> : IClosure {
    public static func has_delta() -> bool {
        return Dielectric.has_delta() || Metal.has_delta();
    }
    public typedef MetalBlendState<Dielectric, Metal> State;
    public static func prepare<EnergyLut : IEnergyLut>(energy : EnergyLut,
                                                       material : openpbr::Material, wi : float3,
                                                       incident : float) -> State {
        return {Dielectric.prepare(energy, material, wi, incident),
                Metal.prepare(energy, material, wi, incident), material.surface.y,
                metal_proposal(energy, material, wi, incident)};
    }
    public static func evaluate(wi : float3, wo : float3, state : State) -> LocalEvaluation {
        let a : LocalEvaluation = Dielectric.evaluate(wi, wo, state.dielectric);
        let b : LocalEvaluation = Metal.evaluate(wi, wo, state.conductor);
        return {kernel::mix_eval(a.response, b.response, state.metalness),
                a.pdf * state.proposal.first_sample_weight +
                    b.pdf * state.proposal.second_sample_weight};
    }
    public static func delta_response(wi : float3, state : State) -> float3 {
        return lerp(Dielectric.delta_response(wi, state.dielectric),
                    Metal.delta_response(wi, state.conductor), state.metalness);
    }
    public static func delta_pdf(state : State) -> float {
        return state.proposal.second_sample_weight +
               state.proposal.first_sample_weight * Dielectric.delta_pdf(state.dielectric);
    }
    public static func marginal_flags(state : State) -> bool {
        return state.metalness > 0 && state.metalness < 1;
    }
    public static func marginal_required(state : State) -> bool {
        return state.metalness < 1;
    }
    public static func sample(wi : float3, random : float3, state : State) -> Proposal {
        var proposal : Proposal;
        let pm = state.proposal.second_sample_weight;
        let pd = state.proposal.first_sample_weight;
        if (pd + pm == 0)
            return kernel::empty_proposal();
        if (pm > 0 && (random.z <= pm || pd == 0))
            proposal = Metal.sample(wi, float3(random.xy, random.z / pm), state.conductor);
        else
            proposal =
                Dielectric.sample(wi, float3(random.xy, (random.z - pm) / pd), state.dielectric);
        if (kernel::has_sample(proposal) && marginal_flags(state) && Metal.has_delta() &&
            kernel::is_delta(proposal.response.flags)) {
            proposal.response = {delta_response(wi, state), kernel::LOBE_DELTA_REFLECTION};
            proposal.pdf = delta_pdf(state);
        }
        return proposal;
    }
};
/// 分数金属与介电反射共用GGX；保留一般混合的采样与delta规则。
public struct SharedMetalBlend<Measure : IMeasure, Dielectric : IReflectionClosure> : IClosure {
    public typedef MetalBlend<Dielectric, Conductor<Measure>> Mixture;
    public typedef MetalBlendState<Dielectric, Conductor<Measure>> State;
    public static func has_delta() -> bool {
        return Measure.has_delta();
    }
    public static func prepare<EnergyLut : IEnergyLut>(energy : EnergyLut,
                                                       material : openpbr::Material, wi : float3,
                                                       incident : float) -> State {
        return Mixture.prepare(energy, material, wi, incident);
    }
    public static func evaluate(wi : float3, wo : float3, state : State) -> LocalEvaluation {
        let reflection : kernel::ReflectionEvaluation =
                             Measure.evaluate(wi, wo, state.conductor.geometry);
        let dielectric : LocalEvaluation =
                             Dielectric.from_reflection(wi, wo, state.dielectric, reflection);
        let metal : LocalEvaluation =
                        Conductor<Measure>.from_reflection(wi, wo, state.conductor, reflection);
        return {kernel::mix_eval(dielectric.response, metal.response, state.metalness),
                dielectric.pdf * state.proposal.first_sample_weight +
                    metal.pdf * state.proposal.second_sample_weight};
    }
    public static func sample(wi : float3, random : float3, state : State) -> Proposal {
        return Mixture.sample(wi, random, state);
    }
    public static func delta_response(wi : float3, state : State) -> float3 {
        return Mixture.delta_response(wi, state);
    }
    public static func delta_pdf(state : State) -> float {
        return Mixture.delta_pdf(state);
    }
    public static func marginal_flags(state : State) -> bool {
        return Mixture.marginal_flags(state);
    }
    public static func marginal_required(state : State) -> bool {
        return Mixture.marginal_required(state);
    }
};
public struct NullMetalState<Metal : IClosure> {
    public var metal : Metal.State;
    public var weight : float;
    public var proposal : kernel::MixState;
};
/// 非金属端没有能量时，金属端获得全部有效提案概率。
public struct NullMetal<Metal : IClosure> : IClosure {
    public static func has_delta() -> bool {
        return Metal.has_delta();
    }
    public typedef NullMetalState<Metal> State;
    public static func prepare<EnergyLut : IEnergyLut>(energy : EnergyLut,
                                                       material : openpbr::Material, wi : float3,
                                                       incident : float) -> State {
        return {Metal.prepare(energy, material, wi, incident), material.surface.y,
                metal_proposal(energy, material, wi, incident)};
    }
    public static func evaluate(wi : float3, wo : float3, state : State) -> LocalEvaluation {
        var evaluated : LocalEvaluation = Metal.evaluate(wi, wo, state.metal);
        evaluated.response.value *= state.weight;
        evaluated.pdf *= state.proposal.second_sample_weight;
        return evaluated;
    }
    public static func sample(wi : float3, random : float3, state : State) -> Proposal {
        if (state.proposal.second_sample_weight == 0)
            return kernel::empty_proposal();
        var proposal : Proposal = Metal.sample(wi, random, state.metal);
        proposal.response.value *= state.weight;
        proposal.pdf *= state.proposal.second_sample_weight;
        if (state.weight < 1 &&
            (!Metal.has_delta() || kernel::is_non_delta(proposal.response.flags)))
            proposal.response.flags |= kernel::LOBE_DIFFUSE_REFLECTION;
        return proposal;
    }
    public static func delta_response(wi : float3, state : State) -> float3 {
        return Metal.delta_response(wi, state.metal) * state.weight;
    }
    public static func delta_pdf(state : State) -> float {
        return state.proposal.second_sample_weight;
    }
    public static func marginal_flags(state : State) -> bool {
        return false;
    }
    public static func marginal_required(state : State) -> bool {
        return Metal.marginal_required(state.metal);
    }
};
/// 先选择组合，再实例化其闭包约束；未使用的共享反射组合无需满足额外约束。
public struct MetalMixture<let shared : bool, Measure : IMeasure, Base : IClosure> {};
public extension<Measure : IMeasure, Base : IReflectionClosure> MetalMixture<true, Measure, Base> {
    public typedef SharedMetalBlend<Measure, Base> Type;
};
public extension<Measure : IMeasure, Base : IClosure> MetalMixture<false, Measure, Base> {
    public typedef MetalBlend<Base, Conductor<Measure>> Type;
};
} // namespace closure
} // namespace openpbr
