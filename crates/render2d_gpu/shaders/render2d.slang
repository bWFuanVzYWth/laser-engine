module render2d;

struct Instance {
    var rect : float4;
    var color : float4;
    var params : float4;
};

struct View {
    Instance *instances;
    uint *outlines;
    float2 scale;
    float2 transform;
    uint *tiles;
    uint areaBase;
    uint filteredCount;
    uint2 *filtered;
    uint2 extent;
    uint2 *grid;
    uint gridStart;
    uint gridCount;
    uint dirtyStart;
    uint dirtyCount;
    uint refStride;
    uint clipBase;
    uint spatialEnd;
    uint areaLookup;
    uint stampLookup;
    uint stampBase;
};
[[vk::push_constant]] ConstantBuffer<View> view;

func curveAddress(uint tag) -> uint {
    return (tag & 0x03ffffffu) << 3;
}

func instanceAt(uint index) -> uint {
    return view.tiles[index] & (view.refStride == 1u ? 0xfffffu : 0xffffffffu);
}
func clipAt(uint index, float2 origin) -> float4 {
    var addr = view.clipBase + 4u * (view.tiles[index] >> 20u);
    if (view.refStride != 1u)
        addr = view.tiles[index + 1u];
    return asfloat(uint4(view.tiles[addr], view.tiles[addr + 1], view.tiles[addr + 2],
                         view.tiles[addr + 3])) -
           origin.xyxy;
}
#include "coverage.slang"
#include "grid.slang"
#include "mitchell.slang"
#include "path.slang"
#ifdef AXIS
#include "axis.slang"
#endif

struct VertexOutput {
    var position : float4 : SV_Position;
    [[vk::location(1)]] nointerpolation var range : uint2 : TEXCOORD1;
};

[shader("vertex")] func vertex_main(vertex_id:uint : SV_VulkanVertexID,
                                    instance_id:uint : SV_VulkanInstanceID) -> VertexOutput {
    let corners
        : float2[6] = {
              float2(0, 0), float2(1, 0), float2(0, 1), float2(0, 1), float2(1, 0), float2(1, 1),
    };
    if ((view.filteredCount & 0x80000000u) != 0u) {
        let run = view.grid[6u + instance_id].x;
        let r = view.instances[run].rect;
        let pos = r.xy + corners[vertex_id] * float2(r.z, 16.);
        return {float4(pos * view.transform - 1.0, 0.0, 1.0), uint2(instance_id, 0)};
    }
    let base = 4 * instance_id;
    let origin = float2(view.tiles[base], view.tiles[base + 1]);
    let pos = origin + corners[vertex_id] * 16.0;
    if (view.filteredCount != 0u)
        return {float4(pos * view.transform - 1.0, 0.0, 1.0), uint2(instance_id, 0)};
    return {float4(pos * view.transform - 1.0, 0.0, 1.0),
            uint2(view.tiles[base + 2], view.tiles[base + 3])};
}

    [shader("fragment")] float4 filtered_main(VertexOutput input)
    : SV_Target0 {
    let local = uint2(input.position.xy) % 16u;
    return unpackColor(view.filtered[input.range.x * 256u + local.y * 16u + local.x]);
}

#ifdef JUMP
#include "jump.slang"
#ifdef DEVICE_BINS
#include "device_bins.slang"
#endif
#endif
