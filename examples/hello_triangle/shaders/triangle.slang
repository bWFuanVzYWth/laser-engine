module triangle;

struct VertexInput {
    [[vk::location(0)]]
    float2 position;
    [[vk::location(1)]]
    float4 color;
};

struct VertexOutput {
    float4 position : SV_Position;
    [[vk::location(0)]]
    float4 color;
};

struct FragmentOutput {
    float4 color : SV_Target0;
};

[shader("vertex")] func vertex_main(input : VertexInput) -> VertexOutput {
    let position = float4(input.position, 0.0, 1.0);
    let output : VertexOutput = {position, input.color};
    return output;
}

                                                                [shader("fragment")] func
                                                            fragment_main(input : VertexOutput)
                                                                ->FragmentOutput {
    let output : FragmentOutput = {input.color};
    return output;
}
