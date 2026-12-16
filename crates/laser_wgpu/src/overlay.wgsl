struct Shape { rect:vec4f, color:vec4f, params:vec4f }
struct Info { extent:vec2u, scale:f32, stride:u32, clips:u32, side:u32 }
@group(0) @binding(0) var<storage,read> shapes:array<Shape>;
@group(0) @binding(1) var<storage,read> words:array<u32>;
@group(0) @binding(2) var<storage,read> tiles:array<u32>;
@group(0) @binding(3) var<uniform> info:Info;
struct Tile { @builtin(position) p:vec4f, @location(0) @interpolate(flat) span:vec2u }
@vertex fn vs(@builtin(vertex_index) i:u32,@builtin(instance_index) n:u32)->Tile {
    let k=n*4u;
    let corners=array(vec2u(0,0),vec2u(1,0),vec2u(0,1),vec2u(0,1),vec2u(1,0),vec2u(1,1));
    let p=vec2f(vec2u(tiles[k],tiles[k+1])+corners[i]*info.side);
    return Tile(vec4f(p/vec2f(info.extent)*vec2f(2,-2)+vec2f(-1,1),0,1),vec2u(tiles[k+2],tiles[k+3]));
}
fn point(i:u32,r:vec4f)->vec2f {
    return r.xy+bitcast<vec2f>(vec2u(words[i],words[i+1]))*r.zw;
}
fn eval_curve(a:vec2f,b:vec2f,c:vec2f,d:vec2f,t:f32)->vec2f {
    return ((d*t+c)*t+b)*t+a;
}
// 对单调曲线做有向面积积分，先裁剪 y，再按 x 边界分段。
fn root(a:f32,b:f32,c:f32,d:f32,end:f32,v:f32)->f32 {
    if (v<=min(a,end)){return select(1.,0.,a<end);}
    if (v>=max(a,end)){return select(0.,1.,a<end);}
    if (d==0. && c==0.){return (v-a)/b;}
    var l=0.; var h=1.;
    for(var i=0;i<16;i++){
        let t=(l+h)*0.5;
        if (((((d*t+c)*t+b)*t+a)<v)==(a<end)){l=t;}else{h=t;}
    }
    return (l+h)*0.5;
}
fn edge(tag:u32,r:vec4f,lo:vec2f,hi:vec2f)->f32 {
    let start=(tag&0x03ffffffu)*8u;
    let degree=tag>>30u;
    let a=point(start,r)-lo;
    let e=point(start+degree*2u,r)-lo;
    let size=hi-lo;
    let dy=clamp(e.y,0.,size.y)-clamp(a.y,0.,size.y);
    if (dy==0. || max(a.x,e.x)<=0.){return 0.;}
    if (min(a.x,e.x)>=size.x){return size.x*dy;}
    var b=e-a; var c=vec2f(0); var d=vec2f(0);
    if(degree==2u){
        b=2.*(point(start+2u,r)-lo-a); c=e-a-b;
    }
    if(degree==3u){
        b=3.*(point(start+2u,r)-lo-a); c=3.*(point(start+4u,r)-lo-a)-2.*b; d=e-a-b-c;
    }
    let y0=root(a.y,b.y,c.y,d.y,e.y,0.);
    let y1=root(a.y,b.y,c.y,d.y,e.y,size.y);
    let l=min(y0,y1); let h=max(y0,y1);
    var left=l; var right=h; var full=0.;
    if(min(a.x,e.x)<0. || max(a.x,e.x)>size.x){
        let x0=clamp(root(a.x,b.x,c.x,d.x,e.x,0.),l,h);
        let x1=clamp(root(a.x,b.x,c.x,d.x,e.x,size.x),l,h);
        left=min(x0,x1); right=max(x0,x1);
        full=size.x*(eval_curve(a,b,c,d,select(x1,h,a.x<e.x)).y-eval_curve(a,b,c,d,select(l,x1,a.x<e.x)).y);
    }
    let m=(left+right)*0.5; let h2=(right-left)*0.5;
    let t=m+vec3f(-0.77459667,0,0.77459667)*h2;
    let x=((d.x*t+c.x)*t+b.x)*t+a.x;
    return full+h2*dot(x*((3.*d.y*t+2.*c.y)*t+b.y),vec3f(5,8,5)/9.);
}
fn glyph(r:vec4f,params:vec4f,lo:vec2f,hi:vec2f)->f32 {
    let table=bitcast<u32>(params.y);
    let bands=u32(params.z);
    let rows=min(vec2u(max(vec2f(0),(vec2f(lo.y,hi.y)-r.y)/r.w)*params.z),vec2u(bands-1));
    var sum=0.;
    for(var row=rows.x;row<=rows.y;row++){
        let k=table+row*2u;
        for(var j=words[k];j<words[k+1];j++){
            let tag=words[j];
            if(row==rows.x || ((tag>>26u)&15u)>=row){sum+=edge(tag,r,lo,hi);}
        }
    }
    return min(abs(sum),(hi.x-lo.x)*(hi.y-lo.y));
}
fn box_area(r:vec4f,radius:f32,lo:vec2f,hi:vec2f)->f32 {
    let a=max(lo,r.xy); let b=min(hi,r.xy+r.zw);
    if(any(b<=a)){return 0.;}
    let rad=clamp(radius,0.,min(r.z,r.w)*0.5);
    let q=abs((a+b-r.zw)*0.5-r.xy)-r.zw*0.5+rad;
    let area=(b.x-a.x)*(b.y-a.y);
    if(any(q<=vec2f(0))){return area;}
    return area*clamp(rad+0.5-length(q),0.,1.);
}
@fragment fn fs(tile:Tile)->@location(0) vec4f {
    let p=floor(tile.p.xy);
    var out=vec4f(0);
    for(var i=tile.span.x;i<tile.span.y;i+=info.stride){
        let refid=tiles[i];
        let short=info.stride==1u;
        let id=select(refid,refid&0xfffffu,short);
        var clip=refid>>20u;
        if(!short){clip=tiles[i+1];}
        let k=info.clips+4u*clip;
        let lo=max(p,bitcast<vec2f>(vec2u(tiles[k],tiles[k+1])));
        let hi=min(p+1.,bitcast<vec2f>(vec2u(tiles[k+2],tiles[k+3])));
        let s=shapes[id]; let r=s.rect*info.scale;
        if(any(hi<=lo)||any(hi<=r.xy)||any(lo>=r.xy+r.zw)){continue;}
        var area=0.;
        if(s.params.x==0.){
            let rad=s.params.y*info.scale; let w=s.params.z*info.scale;
            area=box_area(r,rad,lo,hi);
            if(w>0.){area=max(0.,area-box_area(r+vec4f(w,w,-2.*w,-2.*w),rad-w,lo,hi));}
        }else if(s.params.x==1.){area=glyph(r,s.params,lo,hi);}
        let src=s.color*area;
        out=src+out*(1.-src.a);
    }
    return out;
}
