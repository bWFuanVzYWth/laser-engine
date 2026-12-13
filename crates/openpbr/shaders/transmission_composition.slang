// SPDX-FileCopyrightText: Copyright (c) 2026 linlin
// SPDX-License-Identifier: GPL-3.0-only AND Apache-2.0
/// Solid/Thin白名单数值部件。连续折射公式据RoboCute适配，来源见assets/NOTICE.md；第三方源保持不变。
module transmission_composition;
import selection;
import composition;
import primary_policy;
import math_fresnel;
import math_delta;
import math_microfacet_distribution;
import math_microfacet_energy;
import math_spectrum;
import contract_sample;
import contract_flags;
import dielectric_refract;
namespace openpbr {
namespace closure {
public interface ITransmission {
    associatedtype State;
    static func prepare<EnergyLut : IEnergyLut>(energy : EnergyLut, roughness : float, ior : float,
                                                extinction : float3, wi : float3) -> State;
    static func evaluate<let equal_branch_mass : bool = false>(wi : float3, wo : float3,
                                                               state : State)
        ->LocalEvaluation;
    static func sample<let equal_branch_mass : bool = false>(wi : float3, random : float3,
                                                             state : State)
        ->Proposal;
};
public struct SolidDelta : ITransmission {
    public typedef float State;
    public static func prepare<EnergyLut : IEnergyLut>(energy : EnergyLut, roughness : float,
                                                       ior : float, extinction : float3,
                                                       wi : float3) -> State {
        return ior;
    }
    public static func evaluate<let equal_branch_mass : bool = false>(wi : float3, wo : float3,
                                                                      state : State)
        -> LocalEvaluation {
        return {};
    }
    public static func sample<let equal_branch_mass : bool = false>(wi : float3, random : float3,
                                                                    state : State) -> Proposal {
        return kernel::refractive_delta_sample<equal_branch_mass>(
            wi, random.z, dielectric_fresnel(state), kernel::LOBE_ALL);
    }
};
public struct SolidState {
    public var alpha : float;
    public var ior : float;
    public var compensation : float2;
};
public struct SolidContinuous : ITransmission {
    public typedef SolidState State;
    public static func prepare<EnergyLut : IEnergyLut>(energy : EnergyLut, roughness : float,
                                                       ior : float, extinction : float3,
                                                       wi : float3) -> State {
        let alpha : float = roughness * roughness;
        let distribution : kernel::Microfacet = {float2(alpha)};
        return {alpha, ior,
                kernel::dielectric_energy<false, true, true, true>(energy, distribution, wi.z, ior,
                                                                   roughness)
                    .xy};
    }
    public static func evaluate<let equal_branch_mass : bool = false>(wi : float3, wo : float3,
                                                                      state : State)
        -> LocalEvaluation {
        var evaluated : LocalEvaluation =
                            solid_evaluate<equal_branch_mass>(wi, wo, state.alpha, state.ior);
        if (evaluated.response.flags != 0)
            evaluated.response.value *= kernel::is_transmissive(evaluated.response.flags)
                                            ? state.compensation.y
                                            : state.compensation.x;
        return evaluated;
    }
    public static func sample<let equal_branch_mass : bool = false>(wi : float3, random : float3,
                                                                    state : State) -> Proposal {
        var proposal : Proposal =
                           solid_sample<equal_branch_mass>(wi, random, state.alpha, state.ior);
        if (proposal.response.flags != 0)
            proposal.response.value *= kernel::is_transmissive(proposal.response.flags)
                                           ? state.compensation.y
                                           : state.compensation.x;
        return proposal;
    }
};
public struct SolidMixed : ITransmission {
    public typedef SolidState State;
    public static func prepare<EnergyLut : IEnergyLut>(energy : EnergyLut, roughness : float,
                                                       ior : float, extinction : float3,
                                                       wi : float3) -> State {
        if (roughness * roughness < 1.0e-4 || ior == 1)
            return {roughness * roughness, ior, float2(1)};
        return SolidContinuous.prepare(energy, roughness, ior, extinction, wi);
    }
    public static func evaluate<let equal_branch_mass : bool = false>(wi : float3, wo : float3,
                                                                      state : State)
        -> LocalEvaluation {
        return state.alpha < 1.0e-4 || state.ior == 1
                   ? LocalEvaluation()
                   : SolidContinuous.evaluate<equal_branch_mass>(wi, wo, state);
    }
    public static func sample<let equal_branch_mass : bool = false>(wi : float3, random : float3,
                                                                    state : State) -> Proposal {
        return state.alpha < 1.0e-4 || state.ior == 1
                   ? SolidDelta.sample<equal_branch_mass>(wi, random, state.ior)
                   : SolidContinuous.sample<equal_branch_mass>(wi, random, state);
    }
};
/// 粗糙度已排除delta，只允许IOR匹配产生直通。
public struct SolidRoughMatched : ITransmission {
    public typedef SolidState State;
    public static func prepare<EnergyLut : IEnergyLut>(energy : EnergyLut, roughness : float,
                                                       ior : float, extinction : float3,
                                                       wi : float3) -> State {
        return ior == 1 ? State(roughness * roughness, ior, float2(1))
                        : SolidContinuous.prepare(energy, roughness, ior, extinction, wi);
    }
    public static func evaluate<let equal_branch_mass : bool = false>(wi : float3, wo : float3,
                                                                      state : State)
        -> LocalEvaluation {
        return state.ior == 1 ? LocalEvaluation()
                              : SolidContinuous.evaluate<equal_branch_mass>(wi, wo, state);
    }
    public static func sample<let equal_branch_mass : bool = false>(wi : float3, random : float3,
                                                                    state : State) -> Proposal {
        return state.ior == 1 ? SolidDelta.sample<equal_branch_mass>(wi, random, 1)
                              : SolidContinuous.sample<equal_branch_mass>(wi, random, state);
    }
};
public struct MatchedSolid : ITransmission {
    public typedef Empty State;
    public static func prepare<EnergyLut : IEnergyLut>(energy : EnergyLut, roughness : float,
                                                       ior : float, extinction : float3,
                                                       wi : float3) -> State {
        return {};
    }
    public static func evaluate<let equal_branch_mass : bool = false>(wi : float3, wo : float3,
                                                                      state : State)
        -> LocalEvaluation {
        return {};
    }
    public static func sample<let equal_branch_mass : bool = false>(wi : float3, random : float3,
                                                                    state : State) -> Proposal {
        return SolidDelta.sample<equal_branch_mass>(wi, random, 1);
    }
};
public struct ThinDeltaState {
    public var ior : float;
    public var extinction : float3;
};
public struct ThinDelta : ITransmission {
    public typedef ThinDeltaState State;
    public static func prepare<EnergyLut : IEnergyLut>(energy : EnergyLut, roughness : float,
                                                       ior : float, extinction : float3,
                                                       wi : float3) -> State {
        return {ior, extinction};
    }
    public static func evaluate<let equal_branch_mass : bool = false>(wi : float3, wo : float3,
                                                                      state : State)
        -> LocalEvaluation {
        return {};
    }
    public static func sample<let equal_branch_mass : bool = false>(wi : float3, random : float3,
                                                                    state : State) -> Proposal {
        return kernel::thin_wall_delta_sample<equal_branch_mass>(
            wi, random.z, dielectric_fresnel(state.ior), float3(1), state.extinction,
            kernel::LOBE_ALL);
    }
};
public struct ThinState {
    public var alpha : float;
    public var ior : float;
    public var extinction : float3;
};
public struct ThinRough<Measure : IMeasure> : ITransmission {
    public typedef ThinState State;
    public static func prepare<EnergyLut : IEnergyLut>(energy : EnergyLut, roughness : float,
                                                       ior : float, extinction : float3,
                                                       wi : float3) -> State {
        return {
            clamp(roughness * roughness * kernel::thin_dielectric_roughness_scaler2(ior), 0.0, 1.0),
            ior, extinction};
    }
    public static func evaluate<let equal_branch_mass : bool = false>(wi : float3, wo : float3,
                                                                      state : State)
        -> LocalEvaluation {
        var wo = wo;
        let transmitted : bool = wo.z < 0;
        if (transmitted)
            wo.z = -wo.z;
        let b : kernel::ReflectionEvaluation =
                    Measure.evaluate(wi, wo, Measure.prepare_alpha(state.alpha));
        if (b.flags == 0)
            return {};
        let rt : kernel::InterfaceResponse = kernel::thin_wall_rt(
                     b.micro_cosine, dielectric_fresnel(state.ior), float3(1), state.extinction);
        var evaluated : LocalEvaluation = {};
        evaluated.response = {float3(b.factor) * (transmitted ? rt.transmission : rt.reflection),
                              transmitted ? kernel::LOBE_SPECULAR_TRANSMISSION : b.flags};
        evaluated.response.value /= kernel::microfacet_directional_albedo_unity<true>(
            Measure.distribution(Measure.prepare_alpha(state.alpha)), wi.z);
        var reflection : float = kernel::spectrum_to_weight(rt.reflection);
        var transmission : float = kernel::spectrum_to_weight(rt.transmission);
        if (equal_branch_mass) {
            let available : bool = reflection + transmission > 0;
            let probability
                : float = openpbr::primary::reflection_probability(reflection, transmission);
            reflection = available ? probability : 0;
            transmission = available ? 1 - probability : 0;
        }
        let sum : float = reflection + transmission;
        if (sum != 0)
            evaluated.pdf = b.pdf * (transmitted ? transmission : reflection) / sum;
        return evaluated;
    }
    public static func sample<let equal_branch_mass : bool = false>(wi : float3, random : float3,
                                                                    state : State) -> Proposal {
        let geometry : Measure.State = Measure.prepare_alpha(state.alpha);
        if (Measure.delta(geometry))
            return ThinDelta.sample<equal_branch_mass>(wi, random, {state.ior, state.extinction});
        let b : kernel::ReflectionProposal = Measure.sample(wi, random, geometry);
        var proposal : Proposal = b.proposal;
        if (proposal.response.flags == 0)
            return proposal;
        let rt : kernel::InterfaceResponse = kernel::thin_wall_rt(
                     b.micro_cosine, dielectric_fresnel(state.ior), float3(1), state.extinction);
        var reflection : float = kernel::spectrum_to_weight(rt.reflection);
        var transmission : float = kernel::spectrum_to_weight(rt.transmission);
        if (equal_branch_mass) {
            let available : bool = reflection + transmission > 0;
            let probability
                : float = openpbr::primary::reflection_probability(reflection, transmission);
            reflection = available ? probability : 0;
            transmission = available ? 1 - probability : 0;
        }
        let sum : float = reflection + transmission;
        if (sum == 0)
            return kernel::empty_proposal();
        if (random.z < transmission / sum) {
            proposal.response.value *= rt.transmission;
            proposal.pdf *= transmission / sum;
            proposal.response.flags = kernel::LOBE_SPECULAR_TRANSMISSION;
            proposal.wo.z = -proposal.wo.z;
        } else {
            proposal.response.value *= rt.reflection;
            proposal.pdf *= reflection / sum;
        }
        proposal.response.value /=
            kernel::microfacet_directional_albedo_unity<true>(Measure.distribution(geometry), wi.z);
        return proposal;
    }
};
public struct MatchedThin : ITransmission {
    public typedef float3 State;
    public static func prepare<EnergyLut : IEnergyLut>(energy : EnergyLut, roughness : float,
                                                       ior : float, extinction : float3,
                                                       wi : float3) -> State {
        return extinction;
    }
    public static func evaluate<let equal_branch_mass : bool = false>(wi : float3, wo : float3,
                                                                      state : State)
        -> LocalEvaluation {
        return {};
    }
    public static func sample<let equal_branch_mass : bool = false>(wi : float3, random : float3,
                                                                    state : State) -> Proposal {
        var proposal : Proposal = kernel::empty_proposal();
        let response : float3 = wi.z > 0 ? exp(-state / wi.z) : float3(0);
        if (wi.z > 0 && kernel::spectrum_to_weight(response) > 0) {
            proposal.wo = -wi;
            proposal.response = {response, kernel::LOBE_DELTA_TRANSMISSION};
            proposal.pdf = 1;
        }
        return proposal;
    }
};
internal struct PrimaryRefractionPolicy<let equal_branch_mass : bool> : kernel::IRefractionPolicy {
    internal typedef float FresnelInput;
    internal typedef float MicrofacetInput;
    internal static func resolve_microfacet(input : MicrofacetInput) -> kernel::Microfacet {
        return kernel::Microfacet(float2(input));
    }
    internal static func resolve_fresnel(input : FresnelInput) -> kernel::SpecularFresnel {
        return dielectric_fresnel(input);
    }
    internal static func adjust(reflection : float, transmission : float) -> float2 {
        if (equal_branch_mass) {
            let available : bool = reflection + transmission > 0;
            let probability
                : float = openpbr::primary::reflection_probability(reflection, transmission);
            return float2(available ? probability : 0, available ? 1 - probability : 0);
        }
        return float2(reflection, transmission);
    }
};
public func solid_evaluate<let equal_branch_mass : bool = false>(wi : float3, wo : float3,
                                                                 alpha : float, ior : float)
    -> LocalEvaluation {
    let joint = kernel::evaluate_solid_microfacet<true, PrimaryRefractionPolicy<equal_branch_mass>>(
        wi, wo, alpha, ior, kernel::LOBE_ALL);
    return {joint.response, joint.pdf};
}

public func solid_sample<let equal_branch_mass : bool = false>(wi : float3, random_value : float3,
                                                               alpha : float, ior : float)
    -> kernel::Proposal {
    return kernel::sample_solid_microfacet<true, true, PrimaryRefractionPolicy<equal_branch_mass>>(
        wi, random_value, alpha, ior, kernel::LOBE_ALL);
}

static const let transmission_is_thin : bool = (selected_flow & FLOW_THIN_TRANSMISSION) != 0;
static const let transmission_is_matched : bool = (selected_flow & FLOW_DIELECTRIC_REFLECTION) == 0;
static const let transmission_is_delta
    : bool = (selected_flow & (FLOW_CONTINUOUS_REFLECTION | FLOW_CONTINUOUS_TRANSMISSION)) == 0;
static const let thin_has_delta
    : bool = (selected_flow & (FLOW_DELTA_REFLECTION | FLOW_DELTA_TRANSMISSION)) != 0;
static const let solid_has_delta_reflection : bool = (selected_flow & FLOW_DELTA_REFLECTION) != 0;
static const let solid_has_matched_domain : bool = (selected_flow & FLOW_DELTA_TRANSMISSION) != 0;
typealias SelectedThinRough =
    TypeSelect<thin_has_delta, ThinRough<MixedMeasure>, ThinRough<Continuous>>.Type;
typealias ReflectingThin = TypeSelect<transmission_is_delta, ThinDelta, SelectedThinRough>.Type;
typealias SelectedThin = TypeSelect<transmission_is_matched, MatchedThin, ReflectingThin>.Type;
typealias SelectedSolidRough =
    TypeSelect<solid_has_matched_domain, SolidRoughMatched, SolidContinuous>.Type;
typealias SelectedSolidMeasure =
    TypeSelect<solid_has_delta_reflection, SolidMixed, SelectedSolidRough>.Type;
typealias ReflectingSolid =
    TypeSelect<transmission_is_delta, SolidDelta, SelectedSolidMeasure>.Type;
typealias SelectedSolid = TypeSelect<transmission_is_matched, MatchedSolid, ReflectingSolid>.Type;
public typealias Transmission = TypeSelect<transmission_is_thin, SelectedThin, SelectedSolid>.Type;
} // namespace closure
} // namespace openpbr
