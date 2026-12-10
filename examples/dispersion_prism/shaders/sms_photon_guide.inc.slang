static const uint SEED_LOCAL_BITS = 9u;

// 高位标识网格和光源，低位按 Morton 码排列同格光子。
func seed_group(int3 cell, uint emitter) -> uint {
    var h = offline_pt::sppm::cell_key(cell) ^ (0x85ebca6bu * emitter);
    h = (h ^ (h >> 16u)) * 0x7feb352du;
    return ((h ^ (h >> 15u)) & (0x7fffffffu >> SEED_LOCAL_BITS)) << SEED_LOCAL_BITS;
}

func seed_morton(float3 grid_position, int3 cell) -> uint {
    let coord = uint3(clamp((grid_position - float3(cell)) * 8., float3(0.), float3(7.)));
    let a = (coord & 1u) | ((coord & 2u) << 2u) | ((coord & 4u) << 4u);
    return a.x | (a.y << 1u) | (a.z << 2u);
}

#if defined(SMS_PHOTON_EMIT)
func emit_seed(uint index, End end, Wavelength wave, offline_pt::PathSampler rng, uint emitter,
               float inverse_width) {
    let maximum = min(params.sms.x, params.frame.y - 1u);
    var target = float3(0.);
    var depth = 0u;
    var events = 0u;
    [loop] while (depth < maximum && end.material >= GLASS && end.material != MISS &&
                  end.beta > 0.) {
        let previous = end;
        end = advance<openpbr::TransportMode.Importance>(end, wave, rng, depth + 2u);
        let n = previous.point.normal;
        let transmission = dot(previous.incoming, n) * dot(-end.incoming, n) < 0.;
        // 从光源追踪，反序记录事件。接收点侧的第一个事件位于低位。
        events = (events << 1u) | uint(transmission);
        target = previous.point.position;
        ++depth;
    }
    var key = MISS;
    if (depth != 0u && end.material < GLASS && end.beta > 0.) {
        let p = end.point.position;
        let address = photon_address(index);
        workspace.Store4(address, uint4(asuint(p), events));
        workspace.Store4(address + 16u, uint4(asuint(normal(end, end.incoming)), depth));
        workspace.Store4(address + 32u, uint4(asuint(target), emitter));
        let cell = offline_pt::sppm::cell(p, inverse_width);
        key = seed_group(cell, emitter) | seed_morton(p * inverse_width, cell);
    }
    workspace.Store2(KEY_BYTES * index, uint2(key, index));
}

#else
struct PhotonGuide {
    offline_pt::sms::Seed seed;
    PhotonProposal proposal;
};

func photon_seed(offline_pt::sms::Receiver receiver, uint emitter, uint maximum) -> PhotonGuide {
    let radius = asfloat(params.sppm.z);
    let inverse_width = rcp(2. * radius);
    let position = receiver.point.position;
    let grid_position = position * inverse_width;
    // 在格坐标中构造宽度为一的查询范围，限制大坐标下舍入造成的格数增长。
    let lo = int3(floor(grid_position - 0.5));
    let hi = min(int3(floor(grid_position + 0.5)), lo + 1);
    let radius_squared = radius * radius;
    var best_distance = radius_squared;
    var second_distance = radius_squared;
    var guide : PhotonGuide = {};
    for (int z = lo.z; z <= hi.z; ++z) {
        for (int y = lo.y; y <= hi.y; ++y) {
            for (int x = lo.x; x <= hi.x; ++x) {
                let cell = int3(x, y, z);
                let group = seed_group(cell, emitter);
                let first = int(photon_lower_bound(group | seed_morton(grid_position, cell)));
                // 只读相近 Morton 码的少量候选，实际距离用于最终比较。
                for (int slot = max(0, first - 2); slot < min(int(params.sppm.y), first + 3);
                     ++slot) {
                    let item = workspace.Load2(KEY_BYTES * uint(slot));
                    if ((item.x >> SEED_LOCAL_BITS) != (group >> SEED_LOCAL_BITS))
                        continue;
                    let address = photon_address(item.y);
                    let site = workspace.Load4(address);
                    let p = asfloat(site.xyz);
                    let offset = p - position;
                    let distance = dot(offset, offset);
                    if (distance >= radius_squared ||
                        any(offline_pt::sppm::cell(p, inverse_width) != cell))
                        continue;
                    let surface = workspace.Load4(address + 16u);
                    if (surface.w > maximum || dot(asfloat(surface.xyz), receiver.normal) <= 0.9 ||
                        abs(dot(offset, receiver.normal)) > 0.1 * radius)
                        continue;
                    let target = workspace.Load4(address + 32u);
                    let target_position = asfloat(target.xyz);
                    let edge = target_position - position;
                    let edge_squared = dot(edge, edge);
                    if (target.w != emitter || dot(edge, receiver.normal) <= 0. ||
                        !(edge_squared > 0.) || !isfinite(edge_squared))
                        continue;
                    let inverse_length_squared = rcp(edge_squared);
                    let spread = clamp(4. * distance * inverse_length_squared, 0.00002, 0.04);
                    let cone = float4(edge * sqrt(inverse_length_squared), spread);
                    let primary = guide.proposal.primary;
                    let same_direction = primary.w > 0. && 2. * (1. - dot(cone.xyz, primary.xyz)) <=
                                                               min(cone.w, primary.w);
                    if (distance < best_distance) {
                        // 最近的光子仍用于 Newton 求根，第二个只用于方向采样。
                        if (!same_direction && primary.w > 0.) {
                            guide.proposal.secondary = primary;
                            second_distance = best_distance;
                        }
                        best_distance = distance;
                        guide.seed = offline_pt::sms::Seed(target_position, surface.w, site.w);
                        guide.proposal.primary = cone;
                    } else if (!same_direction && distance < second_distance) {
                        second_distance = distance;
                        guide.proposal.secondary = cone;
                    }
                }
            }
        }
    }
    return guide;
}
#endif
