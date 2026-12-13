struct FinishCall {
    SpectralPacket nm, radiance;
    float sample_u;
    float3 rgb;
};
struct LocalCall {
    pt::SurfacePoint point;
    sampling::CyclesPure rng;
    uint domain;
    DirectLightWork work;
};
struct EmissionMisCall {
    pt::SurfacePoint point;
    float area;
    uint quad, instance;
    float3 previous;
    float pdf, weight;
};
struct SurfaceInput {
    ShadingPoint point;
    float3 color;
    float roughness, ior, metalness, thin;
};
// nm/材质/方向仅输入；posterior 消费旧密度后改写。输出不包含 BSDF 或展开的提案权重。
struct VertexCall {
    SurfaceInput surface;
    SpectralPacket nm, posterior;
    float3 lamp_direction, sun_direction;
    float lamp_pdf, sun_pdf;
    float3 random;
    uint keep_sampling;
    SpectralPacket lamp, sun, scatter_factor;
    float3 outgoing;
    float next_pdf;
    uint continuing;
};
struct DielectricCall {
    float3 incoming, normal;
    float ratio, random;
    float3 outgoing;
    float weight;
    uint transmitted;
};
// kind: 0 RGB 发光/D65，2 消光系数；原生太阳只在 miss 中求值。
struct SourceCall {
    SpectralPacket nm;
    float3 rgb;
    uint kind;
    SpectralPacket value;
};
