// 由 path_trace.slang 引入。以下为源码标量数据量，不是硬件寄存器或 continuation stack 大小。
enum PathStatus {
    Shadow,
    Scatter,
    Dielectric,
    Miss,
    SolarShadow,
    EmitterShadow,
    Overlay,
    LightPath,
    SpecularChain
};

// 24 个 32-bit 标量 / 96 B：主路径与阴影查询共享。
// 主路径与光谱阴影用 roughness / ior 传入波长键和 PDF，命中时由 closest-hit 覆写。
// 光谱阴影跳过 closest-hit，miss 原位将贡献权重替换为加权光谱。普通阴影只读状态。
struct MaterialHit {
    PathStatus status;
    pt::SurfacePoint endpoint;
    float3 normal_or_extinction;
    float3 color;
    float roughness, ior, metalness, thin;
    float intensity, area;
    uint instance, quad;
    float distance;
    uint emission_mis;

    // 介质的底层界面始终光滑，复用 roughness 槽携带表面染色的等效 alpha。
    func pigment_alpha() -> float {
        return status == PathStatus.Dielectric ? roughness : 0.;
    }
};

// 灯光阴影始终跳过 closest-hit，复用命中字段传递选点。miss 在写回光谱前消费它。
func set_emitter_point(inout MaterialHit hit, lighting::EmitterPoint point) {
    hit.instance = point.instance;
    hit.quad = point.primitive;
    hit.metalness = point.bary.x;
    hit.thin = point.bary.y;
}
func emitter_point(MaterialHit hit) -> lighting::EmitterPoint {
    return {hit.instance, hit.quad, float2(hit.metalness, hit.thin)};
}

// 波长固定于整条路径。miss 只需采样键；不能让 N 个波长扩大命中 payload。
struct WavelengthSample {
    float u;
};

// 消光保留16 B系数，按需展开，不跨查询保存光谱包结果。
// pdf_weights之和为1；closest-hit不接收这些数据。
struct PathState {
    SpectralPacket wavelengths, throughput, pdf_weights;
#if DISPERSION_PASS == 2
    float extinction;
    bool in_glass;
#else
    spectral::CoefficientSpectrum extinction;
#endif
    WavelengthSample wavelength_sample;
    float3 previous_point;
    float medium_ior;
    float bsdf_pdf;
    pt::ChainCoverage chain;
};

// 13 个标量 / 52 B：几何误差界、可见法线及本跳入射方向。局部坐标架按阶段重建。
struct ShadingPoint {
    pt::SurfacePoint endpoint;
    float3 normal, view;
};

// 2N+22 个标量（N=4时120 B）：仅在表面着色阶段内存活，无资源指针，无完整 OpaqueState。
// bsdf.ior==0 表示 Lambert；其余由已解码的 metalness/subsurface 决定光学 flow。
struct PreparedSurface {
    ShadingPoint point;
    openpbr::hwss::State bsdf;
};

// N+7 个标量（N=4 时 44 B），一个灯族的逐波长贡献。几何阴影只查询一次。
struct SpectralShadow {
    float3 origin, direction;
    SpectralPacket contribution;
    float limit;
};
