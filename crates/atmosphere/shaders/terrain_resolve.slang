import atmosphere_shadow_resolve;
import atmosphere_terrain_frame;
using namespace atmosphere;

struct SolidTriangles : IBlockerCoverage {
    static func accepts(instance : uint, primitive : uint, bary : float2, front : bool) -> bool {
        return true;
    }
}

[[vk::binding(0, 0)]] var frames : StructuredBuffer<TerrainFrame>;
[[vk::binding(1, 0)]] var cells : RWStructuredBuffer<uint4>;
[[vk::binding(2, 0)]] var scene : RaytracingAccelerationStructure;
[[vk::binding(3, 0)]] var first_hits : RWStructuredBuffer<uint>;
[[vk::binding(4, 0)]] var demand : StructuredBuffer<uint>;

[shader("compute")][numthreads(8, 8, 1)] func terrain_resolve(uint3 id : SV_DispatchThreadID)
    -> void {
        resolve_shadow_column<SolidTriangles>(id, frames[0], cells, scene, first_hits, demand);
    }
