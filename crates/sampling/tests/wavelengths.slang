import sampling;
import visible_wavelengths;
[[vk::binding(0, 0)]] RWStructuredBuffer<uint4> records;

[shader("compute")][numthreads(64, 1, 1)] void main(uint3 id : SV_DispatchThreadID) {
    let n = id.x;
    let seed = 0xc6c9dc26u;
    let pt = sampling::Sobol::progressive(uint2(524, 8), uint2(n, 0), seed);
    let rt = sampling::Sobol::realtime(uint2(256 + (n & 255), 512 + (n >> 8)), 37, seed);
    let vcm = sampling::Sobol::progressive(0u, uint2(n, 0), seed ^ 0x25b84ef1u);
    let u = pt.wavelength_packet();
    records[3 * n] = asuint(color::spectrum::packet_cdf(u));
    records[3 * n + 1] = asuint(color::spectrum::packet_cdf(rt.wavelength_packet()));
    let lane = n & 3u;
    let single = color::spectrum::rotate_cdf<1>(u, float(lane) * 0.25).x;
    let z = vcm.sample_3d().z;
    float inverse_pdf;
    let nm = color::spectrum::sample_visible_400_700(z, inverse_pdf);
    records[3 * n + 2] = asuint(float4(single, z, nm, inverse_pdf));
}
