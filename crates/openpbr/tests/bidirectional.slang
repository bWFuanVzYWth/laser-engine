module bidirectional;
import fixture;
import pt;
import dispersion;
import spectral_path;
import spectrum_packet;
import dielectric_contract;
import dielectric_refract;
import math_delta;
import mers_hwss;
import contract_sample;
import contract_flags;
#include "spectrum_config.slangh"

using namespace openpbr;
using namespace openpbr::kernel;

func test_spectral_path(uint index, bool hero_supported) {
    SpectralPacket a = SpectralPacket(0.);
    SpectralPacket b = SpectralPacket(0.);
#define F(i)                                                                                       \
    packet_set(a, i, float(i + 1));                                                                \
    packet_set(b, i, float(SPECTRAL_CHANNELS - i));
    PACKET_EACH(F)
#undef F
    spectral_path::PrefixDensity camera = spectral_path::PrefixDensity();
    spectral_path::PrefixDensity light = spectral_path::PrefixDensity();
    if (!hero_supported)
        packet_set(a, 0, 0.);
    let forward = spectral_path::advance_prefix(camera, a);
    let reverse = spectral_path::advance_prefix(light, b);
    let joint = exp2(spectral_path::shared_hero_log_density(camera, light));
    var throughput = SpectralPacket(1. / float(SPECTRAL_CHANNELS));
    let condition = spectral_path::collapse_prefix(camera, throughput);
    let condition_again = spectral_path::collapse_prefix(camera, throughput);
    store(index, 0, float4(forward, reverse, joint, exp2(camera.log_density)));
    store(
        index, 1,
        float4(condition, condition_again, packet_lane(throughput, 0), packet_lane(throughput, 1)));
    store(index, 3,
          float4(cauchy_ior(1.5, 60., 1., 486.1), cauchy_ior(1.5, 60., 1., 587.6),
                 cauchy_ior(1.5, 60., 1., 656.3), cauchy_ior(1.5, 0., 0., 486.1)));
    store(index, 4,
          float4(exp2(spectral_path::shared_hero_log_density(camera, light)),
                 packet_lane(camera.posterior, 0), packet_lane(camera.posterior, 1),
                 dot(throughput, SpectralPacket(1.))));
}

func test_dielectric(uint index, Case c) {
    let wi = normalize(c.view.xyz);
    let eta = c.transmitted.x / c.incident.x;
    let fresnel = SpecularFresnel(eta, eta, float3(1.));
    if (c.u.w == 2.) {
        let use_sqrt = c.view.w != 0.;
        let r = refractive_delta_sample(wi, c.u.z, fresnel, LOBE_ALL, use_sqrt);
        let i = refractive_delta_sample<false, TransportMode.Importance>(wi, c.u.z, fresnel,
                                                                         LOBE_ALL, use_sqrt);
        let fwd = refractive_delta_mass(wi, fresnel, LOBE_ALL, use_sqrt);
        let rev = refractive_delta_mass(r.wo, fresnel, LOBE_ALL, use_sqrt);
        store(index, 0, float4(r.wo, r.eta));
        store(index, 1, float4(fwd, rev));
        store_status(index, r.response.flags, i.response.flags);
        store(index, 3, float4(r.pdf, i.pdf, r.response.value.x, i.response.value.x));
        return;
    }
    TransmissionState state = {};
    state.specular_microfacet.alpha = float2(c.view.w);
    state.specular_fresnel = fresnel;
    let r = refractive_sample_continuous(wi, c.u.xyz, state, LOBE_ALL);
    let e = refractive_evaluate_continuous(wi, r.wo, state, LOBE_ALL);
    let i = refractive_sample_continuous<TransportMode.Importance>(wi, c.u.xyz, state, LOBE_ALL);
    let rev = refractive_evaluate_continuous<TransportMode.Importance>(r.wo, wi, state, LOBE_ALL);
    store(index, 0, float4(r.wo, r.eta));
    store(index, 1, float4(r.pdf, i.pdf, e.pdf, refractive_reverse_pdf(wi, r.wo, state, LOBE_ALL)));
    store_status(index, r.response.flags, i.response.flags);
    store(index, 3,
          float4(r.response.value.x, i.response.value.x, e.response.value.x, rev.response.value.x));
}

[shader("compute")][numthreads(64, 1, 1)] func main(uint3 id : SV_DispatchThreadID) -> void {
    Case c;
    if (!read_case(id.x, c))
        return;
    store_status(id.x);
    if (c.u.w == 0.) {
        test_spectral_path(id.x, c.view.w != 0.);
    } else if (c.u.w == 1. || c.u.w == 2.) {
        test_dielectric(id.x, c);
    } else {
        let wi = normalize(c.view.xyz);
        let wo = normalize(c.u.xyz);
        let ng = float3(0., 0., 1.);
        let ns = normalize(float3(0.6, 0., 0.8));
        let energy = energy_lut();
        let r = c.view.w;
        let color = SpectralPacket(0.6);
        let sss = SpectralPacket(0.);
        let s = hwss::prepare(energy, color, sss, r, c.transmitted.x, 0., 0., wi);
        let ref_state = hwss::prepare(energy, color, sss, r, c.transmitted.x, 0., 0., wo);
        let sample = hwss::sample(wo, float3(0.2, 0.3, 0.01), ref_state);
        store(id.x, 0,
              float4(packet_lane(hwss::evaluate(wi, wo, s).pdf, 0),
                     packet_lane(hwss::reverse_pdf(energy, wi, wo, s, false), 0),
                     packet_lane(hwss::evaluate(wo, wi, ref_state).pdf, 0), wi.z));
        store(id.x, 1,
              float4(pt::surface_density_jacobian(2. * wo, ng),
                     pt::surface_density_jacobian(float3(0.), ng),
                     pt::importance_shading_normal_factor(wi, wo, ng, ns),
                     pt::importance_shading_normal_factor(wi, wo, ng, ng)));
        store(id.x, 3,
              float4(packet_lane(hwss::reverse_pdf(energy, sample.direction, wo, s, true), 0),
                     packet_lane(sample.value.pdf, 0), wo.z, float(sample.value.flags)));
    }
}
