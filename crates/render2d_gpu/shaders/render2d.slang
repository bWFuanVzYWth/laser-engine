module render2d;

struct Instance {
    var rect : float4;
    var basis : float4;
    var color : float4;
    var params : float4;
};

struct View {
    Instance *instances;
    uint *outlines;
    float2 scale;
    float2 transform;
    float4 clip;
};
[[vk::push_constant]] ConstantBuffer<View> view;

#include "coverage.slang"
#include "path.slang"

struct VertexOutput {
    var position : float4 : SV_Position;
    [[vk::location(1)]] nointerpolation var rect : float4 : TEXCOORD1;
    [[vk::location(2)]] nointerpolation var basis : float4 : TEXCOORD2;
    [[vk::location(3)]] nointerpolation var color : float4 : COLOR0;
    [[vk::location(4)]] nointerpolation var params : float4 : TEXCOORD3;
};

[shader("vertex")] func vertex_main(vertex_id:uint : SV_VulkanVertexID,
                                    instance_id:uint : SV_VulkanInstanceID) -> VertexOutput {
    let corners
        : float2[6] = {
              float2(0, 0), float2(1, 0), float2(0, 1), float2(0, 1), float2(1, 0), float2(1, 1),
    };
    let instance = view.instances[instance_id];
    let rect = instance.rect * view.scale.xyxy;
    let basis = instance.basis * view.scale.xyxy;
    var start = rect.xy;
    var size = rect.zw;
    if (instance.params.x == 2.0) {
        start += min(basis.xy, 0.0) + min(basis.zw, 0.0);
        size = abs(basis.xy) + abs(basis.zw);
    }
    let pos = start - 1.0 + corners[vertex_id] * (size + 2.0);
    return {float4(pos * view.transform - 1.0, 0.0, 1.0), rect, basis, instance.color,
            instance.params};
}

    [shader("fragment")] float4 fragment_main(VertexOutput input)
    : SV_Target0 {
    let lo = max(input.position.xy - 0.5, view.clip.xy);
    let hi = min(input.position.xy + 0.5, view.clip.zw);
    let pixel = hi - lo;
    if (any(pixel <= 0.0))
        return 0.0;
    let a = input.rect.xy - lo;
    let size = input.rect.zw;
    var area = 0.0;
    if (input.params.x == 0.0) {
        let radius = min(input.params.y * view.scale.x, min(size.x, size.y) * 0.5);
        let width = input.params.z * view.scale.x;
        area = boxArea(a, a + size, radius, pixel);
        if (width > 0.0)
            area -= boxArea(a + width, a + size - width, max(radius - width, 0.0), pixel);
    } else if (input.params.x == 2.0) {
        let b = a + input.basis.xy;
        let d = a + input.basis.zw;
        let c = b + input.basis.zw;
        area = abs(lineArea(a, b, pixel) + lineArea(b, c, pixel) + lineArea(c, d, pixel) +
                   lineArea(d, a, pixel));
    } else {
        area = pathCoverage(a, size, pixel, uint(input.params.y), uint(input.params.z));
    }
    return input.color * clamp(area, 0.0, pixel.x * pixel.y);
}
