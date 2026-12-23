// VkAccelerationStructureInstanceKHR，由每个放置的模板槽与平移生成。
// 模板表每项依次为 BLAS 地址、着色属性地址以及打包的 24 位 SBT 记录号和 8 位实例标志（各 8 B）。
struct Expansion {
    uint *placements;
    uint2 *templates;
    uint *instances;
    uint2 *attributes;

    uint count;
    uint first;
    uint base, translations, similarities;
};
[[vk::push_constant]] ConstantBuffer<Expansion> p;
[shader("compute")][numthreads(64, 1, 1)] void expand_instances(uint3 tid : SV_DispatchThreadID) {
    uint i = p.first + tid.x;
    if (i >= p.count)
        return;
    uint *dst = p.instances + 16 * i;
    uint model;
    uint j = i - p.base;
    if (j < p.translations) {
        uint *src = p.placements + 4 * j;
        model = src[0];
        [unroll] for (uint row = 0; row < 3; ++row) {
            [unroll] for (uint col = 0; col < 3; ++col) dst[row * 4 + col] =
                asuint(float(row == col));
            dst[row * 4 + 3] = src[row + 1];
        }
    } else if (j - p.translations < p.similarities) {
        uint *src = p.placements + 4 * p.translations + 9 * (j - p.translations);
        model = src[0];
        float3 q = asfloat(uint3(src[4], src[5], src[6]));
        float w = asfloat(src[7]), scale = asfloat(src[8]);
        [unroll] for (uint col = 0; col < 3; ++col) {
            float3 axis = float3(col == 0, col == 1, col == 2);
            float3 rotated = (axis + 2 * cross(q, cross(q, axis) + w * axis)) * scale;
            [unroll] for (uint row = 0; row < 3; ++row) dst[row * 4 + col] = asuint(rotated[row]);
            dst[col * 4 + 3] = src[col + 1];
        }
    } else {
        uint *src = p.placements + 4 * p.translations + 9 * p.similarities +
                    13 * (j - p.translations - p.similarities);
        model = src[0];
        [unroll] for (uint row = 0; row < 3; ++row) {
            [unroll] for (uint col = 0; col < 3; ++col) dst[row * 4 + col] = src[4 + 3 * col + row];
            dst[row * 4 + 3] = src[1 + row];
        }
    }
    // 模板最后一个字的高八位为实例可见掩码，默认对所有射线可见。
    dst[12] = i | p.templates[model * 3 + 2].y;
    dst[13] = p.templates[model * 3 + 2].x;
    uint2 address = p.templates[model * 3];
    dst[14] = address.x;
    dst[15] = address.y;
    p.attributes[i] = p.templates[model * 3 + 1];
}
