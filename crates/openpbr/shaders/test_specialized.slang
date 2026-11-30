module specialized_fixture;
import openpbr_api;
import test_openpbr_fixture;
import openpbr_specialized;

#ifndef OPENPBR_CAPABILITY
#error OPENPBR_CAPABILITY must select one compile-time OpenPBR capability
#endif

[shader("compute")][numthreads(64, 1, 1)] func main(uint3 id : SV_DispatchThreadID) -> void {
    var c : Case;
    if (!read_case(id.x, c))
        return;
    let energy = energy_lut();
    if (c.u.w == 2.0) {
        let evaluated : openpbr::Evaluation = openpbr::evaluate_specialized<OPENPBR_CAPABILITY>(
                            energy, c.material, float3(0, 0, 1), c.view.xyz, c.u.xyz, c.incident,
                            c.transmitted);
        let may_evaluate = openpbr::may_evaluate_specialized<OPENPBR_CAPABILITY>(
            c.material, float3(0, 0, 1), c.view.xyz, c.u.xyz, c.incident, c.transmitted);
        store_status(id.x, 0, uint(may_evaluate));
        store_evaluation(id.x, evaluated);
        return;
    }
    if (c.u.w == 3.0 || c.u.w == 4.0) {
        let control = uint(c.view.w);
        let shaded : openpbr::Batch = openpbr::shade_specialized<OPENPBR_CAPABILITY>(
                         energy, c.material, float3(0, 0, 1), c.view.xyz, float3(0.6, 0, 0.8),
                         float3(0.6, 0, -0.8), control & 3u, c.u.xyz, (control & 4u) != 0u,
                         c.incident, c.transmitted);
        let evaluated : openpbr::Evaluation = c.u.w == 3.0 ? shaded.first : shaded.second;
        store_sample(id.x, shaded.scattered, evaluated);
        return;
    }
    let sampled
        : openpbr::Sample = openpbr::sample_specialized<OPENPBR_CAPABILITY>(
              energy, c.material, float3(0, 0, 1), c.view.xyz, c.u.xyz, c.incident, c.transmitted);
    let evaluated : openpbr::Evaluation = openpbr::evaluate_specialized<OPENPBR_CAPABILITY>(
                        energy, c.material, float3(0, 0, 1), c.view.xyz, sampled.direction,
                        c.incident, c.transmitted);
    store_sample(id.x, sampled, evaluated);
}
