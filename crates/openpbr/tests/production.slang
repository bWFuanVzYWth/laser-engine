module production;
import api;
import fixture;
import denoise;
import opaque_reference;
import opaque_evaluate;
import opaque_state;
import math_microfacet_energy;
import compact_lobes;
import contract_sample;
import compact_opaque;
import mers_hwss;
import spectrum_packet;
#include "spectrum_config.slangh"
import contract_flags;
import math_fresnel;
import delta_policy;
import transmission_composition;

public struct CountedEnergy : openpbr::IEnergyLut {
    public openpbr::Energy energy;
    public uint index;
    public func lookup(float3 uvw) -> float4 {
        count_lookup(index);
        return energy.lookup(uvw);
    }
};

[shader("compute")][numthreads(64, 1, 1)] func main(uint3 id : SV_DispatchThreadID) -> void {
    var c : Case;
    if (!read_case(id.x, c))
        return;
    let energy = energy_lut();
    if (c.u.w == 17.) {
        let p = openpbr::sampling::delta_probabilities(c.view.x, c.view.y);
        let r = c.view.x;
        let lossless = openpbr::sampling::lossless_probabilities(r, false, true);
        let split = openpbr::sampling::lossless_probabilities(r, true, true);
        let physical = openpbr::sampling::lossless_probabilities(r, false, false);
        store(id.x, 0, float4(p, lossless));
        store(id.x, 1, float4(split, physical));
        store_status(id.x);
        return;
    }
    if (c.u.w == 18. || c.u.w == 19.) {
        let eta = c.transmitted.x / c.incident.x;
        let proposal =
            c.u.w == 18.
                ? openpbr::closure::SolidDelta.sample<true>(c.view.xyz, c.u.xyz, eta)
                : openpbr::closure::ThinDelta.sample<true>(
                      c.view.xyz, c.u.xyz, openpbr::closure::ThinDeltaState(eta, float3(0.)));
        store(id.x, 0, float4(proposal.wo, proposal.eta));
        store(id.x, 1, float4(proposal.response.value, proposal.pdf));
        let events = proposal.response.flags == openpbr::kernel::LOBE_DELTA_REFLECTION     ? 17u
                     : proposal.response.flags == openpbr::kernel::LOBE_DELTA_TRANSMISSION ? 18u
                                                                                           : 0u;
        store_status(id.x, events);
        return;
    }
    if (c.u.w == 14. || c.u.w == 15. || c.u.w == 16.) {
        store_status(id.x);
        SpectralPacket color = SpectralPacket(0.), sss = SpectralPacket(0.);
#define INPUT(k)                                                                                   \
    packet_set(color, k, k < 3 ? c.material.base_roughness[k % 3] : 0.17 + 0.21 * float(k - 3));   \
    packet_set(sss, k, k < 3 ? c.material.subsurface_albedo()[k % 3] : 0.73 - 0.19 * float(k - 3));
        PACKET_EACH(INPUT)
#undef INPUT
        CountedEnergy counted = {energy, id.x};
        let state = openpbr::hwss::prepare(counted, color, sss, c.material.base_roughness.w,
                                           c.material.surface.x, c.material.surface.y,
                                           c.material.surface.z, c.view.xyz);
        let sampled = openpbr::hwss::sample(c.view.xyz, c.u.xyz, state);
        let wo = c.u.w == 14. ? c.u.xyz : sampled.direction;
        let actual = c.u.w == 14. ? openpbr::hwss::evaluate(c.view.xyz, wo, state) : sampled.value;
        float4 response = 0., density = 0.;
        let hero_state = openpbr::kernel::metallic_state(
            energy, float3(packet_lane(color, 0)), float3(packet_lane(sss, 0)),
            c.material.base_roughness.w, c.material.surface.x, c.material.surface.z,
            c.material.surface.y, c.view.xyz);
        let hero = openpbr::reference::sample(c.view.xyz, c.u.xyz, hero_state);
        float4 actual_response, actual_pdf;
        // 两组读回覆盖六个 lane；view.w 仅选择输出，始终由 lane0 决定共享方向。
        for (uint k = 0; k < 4; ++k) {
            let lane = min(uint(c.view.w) + k, uint(SPECTRAL_CHANNELS - 1));
            actual_response[k] = packet_lane(actual.response, lane);
            actual_pdf[k] = packet_lane(actual.pdf, lane);
            let mono = openpbr::kernel::metallic_state(
                energy, float3(packet_lane(color, lane)), float3(packet_lane(sss, lane)),
                c.material.base_roughness.w, c.material.surface.x, c.material.surface.z,
                c.material.surface.y, c.view.xyz);
            let e = openpbr::reference::evaluate(c.view.xyz, wo, mono);
            response[k] = e.response.value.x;
            density[k] = e.pdf;
            if (c.u.w != 14. && c.material.surface.y == 1.) {
                let metal_sample = openpbr::reference::sample(c.view.xyz, c.u.xyz, mono);
                response[k] = metal_sample.response.value.x;
                density[k] = metal_sample.pdf;
            }
            if (c.u.w != 14. && openpbr::kernel::is_delta(actual.flags)) {
                response[k] =
                    lerp(openpbr::kernel::specular_reflectance(mono.dielectric_fresnel, c.view.z).x,
                         openpbr::kernel::conductor_reflectance(mono.conductor_fresnel, c.view.z).x,
                         c.material.surface.y);
                density[k] = c.material.surface.y == 1. ? 1.
                             : c.material.surface.y == 0.
                                 ? mono.layer.specular_sample_weight
                                 : mono.metal_proposal.second_sample_weight +
                                       mono.metal_proposal.first_sample_weight *
                                           mono.layer.specular_sample_weight;
            }
        }
        store(id.x, 0,
              c.u.w == 15. ? float4(sampled.direction, packet_lane(actual.pdf, 0))
                           : actual_response);
        store(id.x, 1, c.u.w == 15. ? float4(hero.wo, hero.pdf) : response);
        store(
            id.x, 2,
            asfloat(uint4(actual.flags, c.u.w == 14. ? actual.flags : hero.response.flags, id.x + 1,
                          (uint(sizeof(openpbr::hwss::State)) << 16) | uint(lookup_count(id.x)))));
        store(id.x, 3,
              c.u.w == 15.
                  ? float4(float3(packet_lane(actual.response, 0)), packet_lane(actual.pdf, 0))
                  : actual_pdf);
        store(id.x, 4, c.u.w == 15. ? float4(hero.response.value.xxx, hero.pdf) : density);
        return;
    }
    if (c.u.w == 9. || c.u.w == 10. || c.u.w == 11.) {
        store_status(id.x);
        CountedEnergy counted = {energy, id.x};
        let compact = openpbr::kernel::prepare_compact_opaque(
            counted, c.material.base_roughness.xyz, c.material.base_roughness.w,
            c.material.surface.x / c.incident.x, c.material.surface.z, c.material.surface.y,
            c.view.xyz);
        let reference = openpbr::kernel::metallic_state(
            energy, c.material.base_roughness.xyz, c.material.subsurface_albedo(),
            c.material.base_roughness.w, c.material.surface.x / c.incident.x, c.material.surface.z,
            c.material.surface.y, c.view.xyz);
        // 同一紧凑状态先后展开三次，确保 evaluate/sample 均不能回到 LUT。
        let a = openpbr::kernel::opaque_evaluate(c.view.xyz, c.u.xyz,
                                                 openpbr::kernel::expand_compact_opaque(compact));
        let b = openpbr::kernel::opaque_evaluate(c.view.xyz, -c.u.xyz,
                                                 openpbr::kernel::expand_compact_opaque(compact));
        let sample = openpbr::kernel::sample_opaque_marginal(
            c.view.xyz, c.u.xyz, openpbr::kernel::expand_compact_opaque(compact));
        let calls = lookup_count(id.x);
        if (c.u.w == 9.) {
            let old = openpbr::reference::sample(c.view.xyz, c.u.xyz, reference);
            store(id.x, 0, float4(sample.wo, 0));
            store(id.x, 1, float4(old.wo, 0));
            store(id.x, 2,
                  asfloat(uint4(sample.response.flags, old.response.flags, id.x + 1,
                                (uint(sizeof(openpbr::kernel::CompactOpaqueState)) << 16) |
                                    uint(calls))));
            store(id.x, 3, float4(sample.response.value, sample.pdf));
            store(id.x, 4, float4(old.response.value, old.pdf));
        } else if (c.u.w == 10.) {
            let old = openpbr::reference::evaluate(c.view.xyz, c.u.xyz, reference);
            let old_b = openpbr::reference::evaluate(c.view.xyz, -c.u.xyz, reference);
            store(id.x, 0, float4(b.response.value, b.pdf));
            store(id.x, 1, float4(old_b.response.value, old_b.pdf));
            store(id.x, 2,
                  asfloat(uint4(a.response.flags, old.response.flags, id.x + 1,
                                (uint(sizeof(openpbr::kernel::CompactOpaqueState)) << 16) |
                                    uint(calls))));
            store(id.x, 3, float4(a.response.value, a.pdf));
            store(id.x, 4, float4(old.response.value, old.pdf));
        } else {
            // 三个消费者全部进入可观察结果，不能被优化成只展开一次。
            let old_a = openpbr::reference::evaluate(c.view.xyz, c.u.xyz, reference);
            let old_b = openpbr::reference::evaluate(c.view.xyz, -c.u.xyz, reference);
            let old_sample = openpbr::reference::sample(c.view.xyz, c.u.xyz, reference);
            store(id.x, 0, float4(sample.wo, sample.pdf));
            store(id.x, 1, float4(old_sample.wo, old_sample.pdf));
            let flags = sample.response.flags | (a.response.flags << 8) | (b.response.flags << 16);
            let old_flags = old_sample.response.flags | (old_a.response.flags << 8) |
                            (old_b.response.flags << 16);
            store(id.x, 2,
                  asfloat(uint4(flags, old_flags, id.x + 1,
                                (uint(sizeof(openpbr::kernel::CompactOpaqueState)) << 16) |
                                    uint(calls))));
            store(id.x, 3,
                  float4(sample.response.value + a.response.value + b.response.value,
                         sample.pdf + a.pdf + b.pdf));
            store(id.x, 4,
                  float4(old_sample.response.value + old_a.response.value + old_b.response.value,
                         old_sample.pdf + old_a.pdf + old_b.pdf));
        }
        return;
    }
    if (c.u.w == 8.0) {
        let r = c.material.base_roughness.w;
        let m = c.material.surface.y;
        let base = c.material.base_roughness.xyz;
        let sss = c.material.subsurface_albedo();
        let ior = c.material.surface.x / c.incident.x;
        let thin = c.material.surface.z;
        let continuous = r * r >= 1e-4;
        let state = continuous ? openpbr::kernel::metallic_state_impl<true>(
                                     energy, base, sss, r, ior, thin, m, c.view.xyz)
                               : openpbr::kernel::metallic_state_impl<false, true>(
                                     energy, base, sss, r, ior, thin, m, c.view.xyz);
        let old_state =
            openpbr::kernel::metallic_state(energy, base, sss, r, ior, thin, m, c.view.xyz);
        openpbr::kernel::Proposal value;
        if (m == 0. || m == 1.)
            value = continuous ? openpbr::kernel::sample_opaque_marginal_impl<true, false>(
                                     c.view.xyz, c.u.xyz, state)
                               : openpbr::kernel::sample_opaque_marginal_impl<false, false>(
                                     c.view.xyz, c.u.xyz, state);
        else
            value =
                continuous
                    ? openpbr::kernel::sample_opaque_marginal_impl<true>(c.view.xyz, c.u.xyz, state)
                    : openpbr::kernel::sample_opaque_marginal_impl<false>(c.view.xyz, c.u.xyz,
                                                                          state);
        let reference = openpbr::reference::sample(c.view.xyz, c.u.xyz, old_state);
        store_status(id.x, value.response.flags, reference.response.flags);
        store(id.x, 0, float4(value.wo, 0));
        store(id.x, 1, float4(reference.wo, 0));
        store(id.x, 3, float4(value.response.value, value.pdf));
        store(id.x, 4, float4(reference.response.value, reference.pdf));
        return;
    }
    if (c.u.w == 7.0) {
        let state = openpbr::kernel::metallic_state(
            energy, c.material.base_roughness.xyz, c.material.subsurface_albedo(),
            c.material.base_roughness.w, c.material.surface.x / c.incident.x, c.material.surface.z,
            c.material.surface.y, c.view.xyz);
        let value = openpbr::kernel::opaque_evaluate(c.view.xyz, c.u.xyz, state);
        let reference = openpbr::reference::evaluate(c.view.xyz, c.u.xyz, state);
        store_status(id.x, value.response.flags, reference.response.flags);
        store(id.x, 3, float4(value.response.value, value.pdf));
        store(id.x, 4, float4(reference.response.value, reference.pdf));
        return;
    }
    if (c.u.w == 5.0) {
        let value = openpbr::denoise_albedos(energy, c.material, float3(0, 0, 1), c.view.xyz,
                                             c.incident, c.transmitted);
        store(id.x, 0, float4(value.diffuse, 0));
        store(id.x, 1, float4(value.specular, 0));
        store_status(id.x);
        return;
    }
    if (c.u.w == 1.0) {
        store(id.x, 0, energy.lookup(c.view.xyz));
        store_status(id.x);
        return;
    }
    if (c.u.w == 2.0) {
        let evaluated = openpbr::evaluate(energy, c.material, float3(0, 0, 1), c.view.xyz, c.u.xyz,
                                          c.incident, c.transmitted);
        let may_evaluate = openpbr::may_evaluate(c.material, float3(0, 0, 1), c.view.xyz, c.u.xyz,
                                                 c.incident, c.transmitted);
        store_status(id.x, 0, uint(may_evaluate));
        store_evaluation(id.x, evaluated);
        return;
    }
    let s = openpbr::sample(energy, c.material, float3(0, 0, 1), c.view.xyz, c.u.xyz, c.incident,
                            c.transmitted);
    let e = openpbr::evaluate(energy, c.material, float3(0, 0, 1), c.view.xyz, s.direction,
                              c.incident, c.transmitted);
    store_sample(id.x, s, e,
                 uint(openpbr::is_discrete_only(c.material, c.incident, c.transmitted)));
}
