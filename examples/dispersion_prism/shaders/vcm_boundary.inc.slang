struct MergeSurface {
    uint patch, first, end;
};

func merge_surface(uint primitive) -> MergeSurface {
    let row = asuint(spectra[asuint(params.transport.y) + primitive]);
    return MergeSurface(row.x, row.y, row.z);
}

struct MergeEllipse {
    float3 minor;
    float minor_ratio;

    __init(float3 normal, float3 incoming, float cosine) {
        minor = cross(normal, incoming);
        // 单段圆形光束投影到切平面。把长轴限制在查询半径，短轴至少为长轴的一半。
        minor_ratio = clamp(abs(cosine), 0.5, 1.);
    }

    func squared_radius(float3 displacement, float distance_squared, float height) -> float {
        let along_minor = dot(minor, displacement);
        let stretch_squared = rcp(minor_ratio * minor_ratio) - 1.;
        return distance_squared - height * height +
               stretch_squared * along_minor * along_minor / max(dot(minor, minor), 1e-12);
    }
};

func boundary_box_overlaps(float3 position, float radius, float3 low, float3 high) -> bool {
    return all(max(low - position, position - high) <= radius);
}

// AABB 树按先序展开。叶节点保有接收面的绕向，枝节点的 w 指向子树之后。
func merge_near_boundary(MergeSurface surface, float3 position, float radius) -> bool {
    let radius_squared = radius * radius;
    var node = surface.first;
    [loop] while (node < surface.end) {
        let a = spectra[node];
        let b = spectra[node + 1u];
        if (b.w == 0.) {
            node = boundary_box_overlaps(position, radius, a.xyz, b.xyz) ? node + 2u : asuint(a.w);
            continue;
        }
        let edge = b.xyz - a.xyz;
        let from_a = position - a.xyz;
        let t = saturate(dot(from_a, edge) / max(dot(edge, edge), 1e-30));
        let offset = from_a - t * edge;
        if (dot(offset, offset) < radius_squared)
            return true;
        node += 2u;
    }
    return false;
}

func to_unit_ellipse(float3 displacement, float3 normal, float3 stretch, float inverse_radius)
    -> float3 {
    return (displacement - normal * dot(displacement, normal) +
            stretch * dot(displacement, stretch)) *
           inverse_radius;
}

func boundary_correction(float3 a, float3 b, float3 normal) -> float {
    let edge = b - a;
    if (!(dot(edge, edge) > 0.))
        return 0.;
    let tangent = normalize(edge);
    let height = dot(cross(a, tangent), normal);
    if (abs(height) >= 1.)
        return 0.;
    let extent = sqrt(max(0., 1. - height * height));
    let low = max(-extent, dot(a, tangent));
    let high = min(extent, dot(b, tangent));
    if (low >= high)
        return 0.;
    let wedge = height * (high - low);
    // 面内点绕数为 1。逐边用圆内弦的面积替换对应圆弧，其余部分无需积分。
    return wedge - atan2(wedge, height * height + low * high);
}

func clipped_ellipse_fraction(MergeSurface surface, End end, MergeEllipse ellipse, float radius)
    -> float {
    if (surface.first == surface.end)
        return 1.;
    let position = end.point.position;
    let normal = end.point.normal;
    let stretch = ellipse.minor * sqrt((rcp(ellipse.minor_ratio) - 1.) /
                                       max(dot(ellipse.minor, ellipse.minor), 1e-12));
    let base = end.primitive * 3u;
    let toward_inside = ((vertices[base].xyz - position) + (vertices[base + 1u].xyz - position) +
                         (vertices[base + 2u].xyz - position)) /
                        3.;
    // 从命中三角形内侧取极限。局部偏移避免世界坐标舍入将边/角上的点推到面外。
    let offset = toward_inside * (2e-6 * radius / max(radius, length(toward_inside)));
    let inverse_radius = rcp(radius);
    var correction = 0.;
    var node = surface.first;
    [loop] while (node < surface.end) {
        let a = spectra[node];
        let b = spectra[node + 1u];
        if (b.w == 0.) {
            node = boundary_box_overlaps(position, radius, a.xyz, b.xyz) ? node + 2u : asuint(a.w);
            continue;
        }
        if (boundary_box_overlaps(position, radius, min(a.xyz, b.xyz), max(a.xyz, b.xyz))) {
            let p = to_unit_ellipse((a.xyz - position) - offset, normal, stretch, inverse_radius);
            let q = to_unit_ellipse((b.xyz - position) - offset, normal, stretch, inverse_radius);
            correction += boundary_correction(p, q, normal);
        }
        node += 2u;
    }
    // 下限只用于退化、亚像素或曲面投影折叠的局部支撑，避免除零和无界权重。
    return clamp(1. + correction * (0.5 * math::FRAC_1_PI), 1e-5, 1.);
}
