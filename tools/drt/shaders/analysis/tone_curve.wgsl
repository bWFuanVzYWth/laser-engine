struct PlotParameters {
    sample_count:u32, output_peak:f32, input_min:f32, input_max:f32,
}
@group(0) @binding(0) var curve_texture:texture_2d<f32>;
@group(0) @binding(1) var<uniform> params:PlotParameters;
struct VertexOutput { @builtin(position) p:vec4f, @location(0) uv:vec2f }

@vertex fn vs_main(@builtin(vertex_index) i:u32)->VertexOutput{
    let uv=array(vec2f(0,0),vec2f(2,0),vec2f(0,2))[i];
    return VertexOutput(vec4f(uv*2.-1.,0,1),uv);
}
fn sample_axis(i:u32)->f32{
    let v=textureLoad(curve_texture,vec2u(i,0),0).r;
    let lin=select(pow(max(0.,(v+0.055)/1.055),2.4),v/12.92,v<=0.04045);
    return clamp(lin/params.output_peak,0.,1.);
}
// 用屏幕空间导数估算曲线的像素宽度，避免陡峭段断线。
fn stroke(delta:f32,radius:f32)->f32{
    let d=abs(delta)/max(length(vec2f(dpdx(delta),dpdy(delta))),1.e-8);
    return clamp(radius+0.5-d,0.,1.);
}
@fragment fn fs_main(v:VertexOutput)->@location(0) vec4f{
    let x=v.uv.x*f32(params.sample_count-1u);
    let axis=mix(sample_axis(u32(x)),sample_axis(min(u32(x)+1,params.sample_count-1u)),fract(x));
    let identity=0.18*exp2(mix(params.input_min,params.input_max,v.uv.x))/params.output_peak;
    let a=stroke(v.uv.y-axis,0.95);
    let b=stroke(v.uv.y-identity,0.65)*select(0.,1.,identity<=1.);
    let alpha=a+(1.-a)*b;
    let color=(a*vec3f(0.72)+(1.-a)*b*vec3f(0.11,0.26,0.23))/max(alpha,1.e-6);
    return vec4f(color,alpha);
}
