// SPDX-FileCopyrightText: Copyright (c) 2026 linlin
// SPDX-License-Identifier: GPL-3.0-only AND Apache-2.0
/// 反射的离散、连续与混合测度；只建立所需微面状态。
module openpbr_closure_measure;
import openpbr_closure_contracts;
import openpbr_contract_flags;
import openpbr_math_spectrum;
import openpbr_math_microfacet_distribution;
import openpbr_math_microfacet_measure;
import openpbr_math_microfacet_energy;
import openpbr_contract_sample;
import openpbr_opaque_state;

namespace openpbr {
namespace closure {
public struct Smooth : IMeasure {
    public static func has_delta() -> bool {
        return true;
    }
    public typedef Empty State;
    public static func prepare(roughness : float) -> State {
        return {};
    }
    public static func prepare_alpha(alpha : float) -> State {
        return {};
    }
    public static func distribution(state : State) -> kernel::Microfacet {
        return {};
    }
    public static func delta(state : State) -> bool {
        return true;
    }
    public static func evaluate(wi : float3, wo : float3, state : State)
        -> kernel::ReflectionEvaluation {
        return {};
    }
    public static func sample(wi : float3, random : float3, state : State)
        -> kernel::ReflectionProposal {
        return kernel::sample_reflection(wi, random, distribution(state), kernel::LOBE_ALL,
                                         kernel::LOBE_REFLECTION);
    }
    public static func conductor_energy(wi : float3, state : State) -> float {
        return 1;
    }
    public static func dielectric_energy<EnergyLut : IEnergyLut>(energy : EnergyLut, wi : float3,
                                                                 ior : float, state : State,
                                                                 roughness : float) -> float3 {
        return kernel::dielectric_energy<true, false, false, true>(energy, distribution(state),
                                                                   wi.z, ior, roughness);
    }
};
public struct RoughMeasure<let continuous : bool> : IMeasure {
    public static func has_delta() -> bool {
        return !continuous;
    }
    public typedef float State;
    public static func prepare(roughness : float) -> State {
        return roughness * roughness;
    }
    public static func prepare_alpha(alpha : float) -> State {
        return alpha;
    }
    public static func distribution(state : State) -> kernel::Microfacet {
        return {float2(state)};
    }
    public static func delta(state : State) -> bool {
        return !continuous && state < 1.0e-4;
    }
    public static func evaluate(wi : float3, wo : float3, state : State)
        -> kernel::ReflectionEvaluation {
        return kernel::evaluate_reflection_impl<continuous, true>(
            wi, wo, distribution(state), kernel::LOBE_ALL, kernel::LOBE_REFLECTION);
    }
    public static func sample(wi : float3, random : float3, state : State)
        -> kernel::ReflectionProposal {
        return kernel::sample_reflection_impl<continuous, true>(
            wi, random, distribution(state), kernel::LOBE_ALL, kernel::LOBE_REFLECTION);
    }
    public static func conductor_energy(wi : float3, state : State) -> float {
        return delta(state) ? 1
                            : kernel::microfacet_directional_albedo_reflection<true>(
                                  distribution(state), wi.z, float3(1), float3(1))
                                  .x;
    }
    public static func dielectric_energy<EnergyLut : IEnergyLut>(energy : EnergyLut, wi : float3,
                                                                 ior : float, state : State,
                                                                 roughness : float) -> float3 {
        return kernel::dielectric_energy<false, true, false, true>(energy, distribution(state),
                                                                   wi.z, ior, roughness);
    }
};

public typealias Continuous = RoughMeasure<true>;
public typealias MixedMeasure = RoughMeasure<false>;
} // namespace closure
} // namespace openpbr
