// 应用端按堆号展开。路径从高位到低位，浮点运算顺序与 CPU 递归一致。
#include "../../../render2d_gpu/shaders/render2d.slang"
struct Params {
    float2 origin;
    float side;
    float fill;
    float2 split;
    float scale;
    uint depth;
    float4 background;
    float4 palette[16];
};
struct Node {
    float4 geometry;
    float4 box;
};
func params() -> Params {
    return *((Params *)view.outlines);
}
func nodes() -> Node * {
    return (Node *)view.instances;
}
[shader("compute")][numthreads(128, 1, 1)] func produce(uint id : SV_DispatchThreadID) {
    let i = id + 1;
    let p = params();
    if (i >= (2u << p.depth))
        return;
    var o = p.origin;
    var u = float2(p.side, 0.);
    for (int j = firstbithigh(i) - 1; j >= 0; --j) {
        let v = float2(-u.y, u.x);
        let a = u * p.split.x + v * p.split.y;
        o += v;
        if ((i & (1u << j)) != 0) {
            o += a;
            u -= a;
        } else
            u = a;
    }
    let v = float2(-u.y, u.x);
    o = (o + (u + v) * ((1. - p.fill) * 0.5)) * float2(p.scale, -p.scale);
    u = (u * p.fill) * float2(p.scale, -p.scale);
    let w = float2(u.y, -u.x);
    nodes()[i].geometry = float4(o, u);
    nodes()[i].box = float4(min(min(o, o + u), min(o + w, o + u + w)),
                            max(max(o, o + u), max(o + w, o + u + w)));
}
#include "../../../render2d_gpu/shaders/square.slang"
