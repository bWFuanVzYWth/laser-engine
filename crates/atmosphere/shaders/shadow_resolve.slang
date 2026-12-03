module atmosphere_shadow_resolve;
import atmosphere_terrain_frame;
import atmosphere_shadow_math;
namespace atmosphere {
/// 应用只判定候选三角形的实际覆盖；硬件 OMM 的确定态由遍历处理。
public interface IBlockerCoverage {
    static func accepts(instance : uint, primitive : uint, bary : float2, front : bool) -> bool;
}
// 相机射线遵循主查询的覆盖朝向。阻挡列从太阳侧向内查询，覆盖须取接收点向太阳看的那一面。
func terrain_hit_distance<C : IBlockerCoverage, let reverse : bool, let mask : uint>(
    scene : RaytracingAccelerationStructure, ray : RayDesc) -> float {
    var q : RayQuery<RAY_FLAG_NONE>;
    q.TraceRayInline(scene, RAY_FLAG_NONE, mask, ray);
    while (q.Proceed()) {
        if (q.CandidateType() == CANDIDATE_NON_OPAQUE_TRIANGLE &&
            C.accepts(q.CandidateInstanceID(), q.CandidatePrimitiveIndex(),
                      q.CandidateTriangleBarycentrics(), q.CandidateTriangleFrontFace() != reverse))
            q.CommitNonOpaqueTriangleHit();
    }
    return q.CommittedStatus() == COMMITTED_TRIANGLE_HIT ? q.CommittedRayT() : ray.TMax;
}

public func resolve_shadow_column<C : IBlockerCoverage, let camera_mask : uint = 255,
                                  let shadow_mask : uint = 255>(
    id : uint3, f : TerrainFrame, cells : RWStructuredBuffer<uint4>,
    scene : RaytracingAccelerationStructure, first_hits : RWStructuredBuffer<uint>,
    demand : StructuredBuffer<uint>) -> void {
    var cells = cells;
    var first_hits = first_hits;
    // 与当前刷新批共用 TLAS 和覆盖规则。最高位通知积分阶段本射线的终点是否实际改变。
    let slices = TERRAIN_SLICES / f.source.update_stride;
    if (id.z == 0 && id.x < TERRAIN_RADIAL && id.y < slices) {
        let slice = terrain_slice_index(f, id.y);
        let sample = slice * TERRAIN_RADIAL + id.x;
        let camera
            : RayDesc = {f.source.camera_position, 0, terrain_ray(f, id.x, slice), TERRAIN_RANGE_M};
        let bits : uint = asuint(terrain_hit_distance<C, false, camera_mask>(scene, camera));
        let changed = f.source.cold != 0 || (first_hits[sample] & 0x7fffffffu) != bits;
        first_hits[sample] = bits | (uint(changed) << 31u);
    }
    let index = (id.z * 512u + id.y) * 512u + id.x;
    let size = shadow_texel_size(int(id.z));
    let lo = int2(floor(f.source.wrapped_grid / size)) - 256;
    let offset = (id.xy - uint2(lo)) & 511u;
    let word = demand[(id.z * 512 + offset.y) * 16 + offset.x / 32];
    if ((word & (1u << (offset.x % 32))) == 0)
        return;
    let cell = cells[index];
    let last = cell.x;
    let local_cell = lo + int2(offset);
    let tag = terrain_column(f, int(id.z), int2(id.xy));
    // 重叠切片在四个已提交活跃帧内复用同一列。局部场景发布不清理相邻格。
    if (all(cell.yz == tag) && cell.w != 0 && ((f.source.refresh_clock - last) & 0x7fffffffu) < 4u)
        return;
    let delta = (float2(local_cell) + 0.5) * size - f.source.wrapped_grid;
    let origin = f.source.camera_position +
                 f.source.sun_direction * (f.source.sun_depth_offset + 4096.0) +
                 f.source.basis_u * delta.x + f.source.basis_v * delta.y;
    let ray : RayDesc = {origin, 0, -f.source.sun_direction, 8192.0};
    let distance = terrain_hit_distance<C, true, shadow_mask>(scene, ray);
    var blocker : float = -1e20;
    if (distance < ray.TMax) {
        blocker = f.source.wrapped_shadow_plane_depth + 4096.0 - distance;
        blocker -= floor(blocker * (1.0 / 32768.0)) * 32768.0;
    }
    cells[index] = uint4(f.source.refresh_clock, tag, blocker == 0 ? 0x80000000u : asuint(blocker));
}
} // namespace atmosphere
