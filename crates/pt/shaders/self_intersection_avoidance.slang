// SPDX-FileCopyrightText: Copyright (c) 2023 NVIDIA CORPORATION & AFFILIATES. All rights reserved.
// SPDX-License-Identifier: BSD-3-Clause
// https://github.com/NVIDIA/self-intersection-avoidance/tree/5a5c45bc61aca5d095032860058481e0497350e0

implementing pt;

namespace pt {
// c0、c1、c2 依上游三角形重建与遍历误差模型；c1 的求交误差界与硬件有关。
static const let c0 = 5.9604644775390625E-8;
static const let c1 = 1.788139769587360206060111522674560546875E-7;
static const let c2 = 1.19209317972490680404007434844970703125E-7;

public struct Ray {
    public float3 origin;
    public float3 direction;
    public float t_max;
};

public struct SurfacePoint {
    public float3 position;
    public float3 normal;
    public float offset;
};

public struct TriangleEndpoint {
    public float3 position;
    public float3 normal;
    public float base_offset;
    public float3 traversal_weight;
};

struct TriangleData {
    float3 position;
    float3 normal;
    float3 error;
};

func reconstruct_triangle(v0 : float3, v1 : float3, v2 : float3, bary : float2) -> TriangleData {
    precise let edge1 = v1 - v0;
    precise let edge2 = v2 - v0;
    precise let position = v0 + mad(float3(bary.x), edge1, bary.y * edge2);
    precise let extent3 = abs(edge1) + abs(edge2) + abs(edge1 - edge2);
    precise let extent = max(max(extent3.x, extent3.y), extent3.z);
    precise let point : TriangleData = {position, cross(edge1, edge2),
                                        mad(float3(c0), abs(v0), float3(c1 * extent))};
    return point;
}

// 平移最后相加，保持与误差界一致的运算顺序。
func transform_coordinate(row : float4, p : float3) -> float {
    precise let coordinate = row.w + mad(row.x, p.x, mad(row.y, p.y, row.z * p.z));
    return coordinate;
}

/// 用重心坐标和实例变换重建世界空间端点及其位置误差界。
public func triangle_endpoint(v0 : float3, v1 : float3, v2 : float3, bary : float2,
                              object_to_world : float3x4, world_to_object : float3x4)
    -> TriangleEndpoint {
    precise let object = reconstruct_triangle(v0, v1, v2, bary);
    precise let p = object.position;
    precise let world_position = float3(transform_coordinate(object_to_world[0], p),
                                        transform_coordinate(object_to_world[1], p),
                                        transform_coordinate(object_to_world[2], p));
    precise let world_normal_non_unit = mul(transpose((float3x3)world_to_object), object.normal);
    precise let world_scale = rsqrt(dot(world_normal_non_unit, world_normal_non_unit));
    precise let world_normal = world_normal_non_unit * world_scale;
    precise let translation =
        float3(object_to_world[0][3], object_to_world[1][3], object_to_world[2][3]);
    precise let object_absolute = float3x3(abs(object_to_world[0].xyz), abs(object_to_world[1].xyz),
                                           abs(object_to_world[2].xyz));
    precise let inverse_absolute = float3x3(
        abs(world_to_object[0].xyz), abs(world_to_object[1].xyz), abs(world_to_object[2].xyz));
    precise let world_error =
        mad(float3(c1), mul(object_absolute, abs(object.position)), c2 * abs(translation));
    precise let inverse_translation =
        float3(world_to_object[0][3], world_to_object[1][3], world_to_object[2][3]);
    precise let object_error = mad(float3(c2), abs(inverse_translation), object.error);
    precise let object_bound = dot(object_error, abs(object.normal));
    precise let world_bound = dot(world_error, abs(world_normal));
    precise let base_offset = mad(world_scale, object_bound, world_bound);
    precise let traversal_weight =
        (c2 * world_scale) * mul(transpose(inverse_absolute), abs(object.normal));
    precise let point
        : TriangleEndpoint = {world_position, world_normal, base_offset, traversal_weight};
    return point;
}

/// 为世界空间三角形重建端点及其位置误差界。
public func triangle_endpoint(v0 : float3, v1 : float3, v2 : float3, bary : float2)
    -> TriangleEndpoint {
    static const float3x4 identity = float3x4(1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0);
    return triangle_endpoint(v0, v1, v2, bary, identity, identity);
}

/// 计算从该端点发射射线所需的法线偏移量。
public func surface_point(endpoint : TriangleEndpoint) -> SurfacePoint {
    precise let point : SurfacePoint = {endpoint.position, endpoint.normal,
                                        endpoint.base_offset +
                                            dot(endpoint.traversal_weight, abs(endpoint.position))};
    return point;
}

/// 从实例三角形上的重心坐标构造世界空间表面点。
public func triangle_point(v0 : float3, v1 : float3, v2 : float3, bary : float2,
                           object_to_world : float3x4, world_to_object : float3x4) -> SurfacePoint {
    return surface_point(triangle_endpoint(v0, v1, v2, bary, object_to_world, world_to_object));
}

/// 从世界空间三角形上的重心坐标构造表面点。
public func triangle_point(v0 : float3, v1 : float3, v2 : float3, bary : float2) -> SurfacePoint {
    return surface_point(triangle_endpoint(v0, v1, v2, bary));
}

/// 根据出射方向选择法线侧并偏移射线原点。
public func offset_origin(point_value : SurfacePoint, direction : float3) -> float3 {
    precise let offset =
        dot(point_value.normal, direction) < 0.0 ? -point_value.offset : point_value.offset;
    precise let origin = mad(float3(offset), point_value.normal, point_value.position);
    return origin;
}

/// 从偏移后的表面点发射给定参数上限的射线。
public func spawn_ray(point_value : SurfacePoint, direction : float3, t_max : float) -> Ray {
    precise let ray : Ray = {offset_origin(point_value, direction), direction, t_max};
    return ray;
}

/// 构造用于两端点间可见性测试的射线，无法可靠分离端点时返回空值。
public func connection_ray(source : SurfacePoint, target : TriangleEndpoint) -> Optional<Ray> {
    static const float T_MAX = asfloat(0x3f7fffffu);

    precise let delta = target.position - source.position;
    precise let origin = offset_origin(source, delta);
    precise let direction : float3 = target.position - origin;
    precise let target_separation = dot(target.normal, -direction);
    precise let target_offset =
        target.base_offset + dot(target.traversal_weight, abs(origin) + abs(direction));
    precise let target_separation_error = (5.0 * c0) * dot(abs(target.normal), abs(direction));
    if (!(abs(target_separation) > target_offset + target_separation_error)) {
        return none;
    }

    precise let adjusted =
        mad(float3(sign(target_separation) * target_offset), target.normal, direction);
    precise let relative_origin = origin - source.position;
    precise let relative_end = mad(float3(T_MAX), adjusted, relative_origin);
    precise let source_side = dot(source.normal, delta) < 0.0 ? -1.0 : 1.0;
    precise let source_separation = source_side * dot(source.normal, relative_end);
    precise let source_separation_error =
        (6.0 * c0) * dot(abs(source.normal), abs(relative_origin) + abs(adjusted));
    if (!all(float2(dot(direction, delta), dot(adjusted, delta)) > 0.0) ||
        !(source_separation > source.offset + source_separation_error)) {
        return none;
    }

    precise let ray : Ray = {origin, adjusted, T_MAX};
    return ray;
}
} // namespace pt
