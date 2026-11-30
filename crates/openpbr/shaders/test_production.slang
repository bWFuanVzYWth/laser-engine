module production;
import openpbr_api;
import test_openpbr_fixture;
import openpbr_denoise;

[shader("compute")][numthreads(64, 1, 1)] func main(uint3 id : SV_DispatchThreadID) -> void {
    var c : Case;
    if (!read_case(id.x, c))
        return;
    let energy = energy_lut();
    if (c.u.w == 5.0) {
        let value : openpbr::DenoiseAlbedos = openpbr::denoise_albedos(
                        energy, c.material, float3(0, 0, 1), c.view.xyz, c.incident, c.transmitted);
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
        let evaluated : openpbr::Evaluation =
                            openpbr::evaluate(energy, c.material, float3(0, 0, 1), c.view.xyz,
                                              c.u.xyz, c.incident, c.transmitted);
        let may_evaluate = openpbr::may_evaluate(c.material, float3(0, 0, 1), c.view.xyz, c.u.xyz,
                                                 c.incident, c.transmitted);
        store_status(id.x, 0, uint(may_evaluate));
        store_evaluation(id.x, evaluated);
        return;
    }
    let s : openpbr::Sample = openpbr::sample(energy, c.material, float3(0, 0, 1), c.view.xyz,
                                              c.u.xyz, c.incident, c.transmitted);
    let e : openpbr::Evaluation = openpbr::evaluate(energy, c.material, float3(0, 0, 1), c.view.xyz,
                                                    s.direction, c.incident, c.transmitted);
    store_sample(id.x, s, e,
                 uint(openpbr::is_discrete_only(c.material, c.incident, c.transmitted)));
}
