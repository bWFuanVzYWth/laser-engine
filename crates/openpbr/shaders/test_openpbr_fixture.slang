/// OpenPBR GPU 测试与 flow 基准共享的五行回读 ABI。
module test_openpbr_fixture;
import openpbr_api;

public struct Case {
    public var material : openpbr::Material;
    public var view : float4;
    public var u : float4;
    public var incident : float4;
    public var transmitted : float4;
};
[[vk::binding(0, 0)]]
var cases : StructuredBuffer<Case>;
[[vk::binding(1, 0)]]
var output : RWStructuredBuffer<float4>;
[[vk::binding(2, 0)]]
var energy_texture : Texture3D<float4>;
[[vk::binding(3, 0)]]
var energy_sampler : SamplerState;

public func read_case(index : uint, out c : Case) -> bool {
    var count : uint;
    var stride : uint;
    cases.GetDimensions(count, stride);
    if (index >= count) {
        c = {};
        return false;
    }
    c = cases[index];
    return true;
}

public func energy_lut() -> openpbr::Energy {
    return {energy_texture, energy_sampler};
}

public func store(index : uint, row : uint, value : float4) -> void {
    output[index * 5 + row] = value;
}

public func store_status(index : uint, events : uint = 0, detail : uint = 0) -> void {
    store(index, 2, asfloat(uint4(events, detail, index + 1, 0)));
}

public func store_evaluation(index : uint, value : openpbr::Evaluation) -> void {
    store(index, 3, float4(value.response, value.pdf));
}

public func store_sample(index : uint, value : openpbr::Sample, evaluated : openpbr::Evaluation,
                         detail : uint = 0) -> void {
    store(index, 0, float4(value.direction, value.relative_eta));
    store(index, 1, float4(value.response, value.pdf));
    store_status(index, value.events, detail);
    store_evaluation(index, evaluated);
    store(index, 4, value.medium);
}
