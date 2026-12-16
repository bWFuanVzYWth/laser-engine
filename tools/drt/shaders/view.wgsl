// DRT 输出保留原有扩展 sRGB 接口，显示重建和 UI 合成统一在线性域完成。
struct View { image:vec4f, bounds:vec4f, split:f32, gain:f32, encode:f32, pad:f32 }
@group(0) @binding(0) var a:texture_2d<f32>;
@group(0) @binding(1) var b:texture_2d<f32>;
@group(0) @binding(2) var<uniform> view:View;
@vertex fn vs(@builtin(vertex_index) i:u32)->@builtin(position) vec4f {
    return vec4f(array(vec2f(-1,-1),vec2f(3,-1),vec2f(-1,3))[i],0,1);
}
fn linear(src:texture_2d<f32>, coord:vec2i)->vec3f{
    let c=textureLoad(src,clamp(coord,vec2i(0),vec2i(textureDimensions(src))-1),0).rgb;
    let v=abs(c);
    return sign(c)*select(v/12.92,pow((v+0.055)/1.055,vec3f(2.4)),v>vec3f(0.04045));
}
fn reconstruct(src:texture_2d<f32>,uv:vec2f)->vec3f{
    let dim=vec2f(textureDimensions(src));
    let footprint=dim/view.image.zw;
    // 缩小时按像素足迹精确累加分片常量，尤其避免明亮孤立样本被漏采。
    if(min(footprint.x,footprint.y)>1.001){
        let lo=max((uv-0.5/view.image.zw)*dim,vec2f(0));
        let hi=min((uv+0.5/view.image.zw)*dim,dim);
        var total=vec3f(0.);
        let stop=vec2i(ceil(hi));
        for(var y=i32(lo.y);y<stop.y;y++){
            let wy=min(f32(y+1),hi.y)-max(f32(y),lo.y);
            for(var x=i32(lo.x);x<stop.x;x++){
                let wx=min(f32(x+1),hi.x)-max(f32(x),lo.x);
                total+=linear(src,vec2i(x,y))*(wx*wy);
            }
        }
        return total/((hi.x-lo.x)*(hi.y-lo.y));
    }
    let p=uv*dim-0.5;
    let i=vec2i(floor(p)); let f=fract(p);
    return mix(mix(linear(src,i),linear(src,i+vec2i(1,0)),f.x),
               mix(linear(src,i+vec2i(0,1)),linear(src,i+vec2i(1,1)),f.x),f.y);
}
@fragment fn image(@builtin(position) p:vec4f)->@location(0) vec4f{
    let uv=(p.xy-view.image.xy)/view.image.zw;
    if(any(p.xy<view.bounds.xy)||any(p.xy>=view.bounds.zw)||any(uv<vec2f(0))||any(uv>=vec2f(1))){
        return vec4f(vec3f(0.008568126),1);
    }
    if(p.x<view.split){return vec4f(reconstruct(a,uv),1);}
    return vec4f(reconstruct(b,uv),1);
}
@fragment fn present(@builtin(position) p:vec4f)->@location(0) vec4f{
    var v=textureLoad(a,vec2i(p.xy),0).rgb*view.gain;
    if(view.encode!=0.){
        v=select(12.92*v,1.055*pow(max(v,vec3f(0)),vec3f(1./2.4))-0.055,v>vec3f(0.0031308));
    }
    return vec4f(v,1);
}

@fragment fn thumbnail(@builtin(position) p:vec4f)->@location(0) vec4f{
    let uv=(p.xy-view.image.xy)/view.image.zw;
    let pixel=vec2i(uv*vec2f(textureDimensions(a)));
    return vec4f(textureLoad(a,clamp(pixel,vec2i(0),vec2i(textureDimensions(a))-1),0).rgb,1.);
}
