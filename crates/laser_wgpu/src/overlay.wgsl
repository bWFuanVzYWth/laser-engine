struct Shape { rect:vec4f, color:vec4f, params:vec4f }
struct Info { extent:vec2u, stride:u32, clips:u32, side:u32 }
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
    for(var i=0;i<48;i++){
        let t=(l+h)*0.5;
        if (t==l || t==h){break;}
        if (((((d*t+c)*t+b)*t+a)<v)==(a<end)){l=t;}else{h=t;}
    }
    return (l+h)*0.5;
}
fn curve_area(start:u32,degree:u32,r:vec4f,lo:vec2f,hi:vec2f)->f32 {
    let a=point(start,r)-lo;
    let e=point(start+degree*2u,r)-lo;
    let size=hi-lo;
    let dy=clamp(e.y,0.,size.y)-clamp(a.y,0.,size.y);
    if (dy==0. || max(a.x,e.x)<=0.){return 0.;}
    if (min(a.x,e.x)>=size.x){return size.x*dy;}
    if (degree==1u){
        let y=clamp(vec2f(a.y,e.y),vec2f(0),vec2f(size.y));
        let x=a.x+(e.x-a.x)*((y-a.y)/(e.y-a.y));
        let left=min(x.x,x.y);
        let span=abs(x.y-x.x);
        if (span==0.){return clamp(left,0.,size.x)*dy;}
        let t=saturate((vec2f(0.,size.x)-left)/span);
        let cx=clamp(x,vec2f(0),vec2f(size.x));
        return dy*(size.x*(1.-t.y)+0.5*(cx.x+cx.y)*(t.y-t.x));
    }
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
            if(row==rows.x || ((tag>>26u)&15u)>=row){sum+=curve_area((tag&0x03ffffffu)*8u,tag>>30u,r,lo,hi);}
        }
    }
    return min(abs(sum),(hi.x-lo.x)*(hi.y-lo.y));
}
// 第一象限矩形落在圆外的面积。与 Vulkan 的 cornerLoss 共用圆弓公式。
fn corner_loss(lower:vec2f,hi:vec2f,r:f32)->f32 {
    let lo=max(lower,vec2f(0));
    if(any(hi<=lo) || dot(hi,hi)<=r*r){return 0.;}
    let total=(hi.x-lo.x)*(hi.y-lo.y);
    if(dot(lo,lo)>=r*r){return total;}
    let a=clamp(sqrt(max(0.,(r-hi.y)*(r+hi.y))),lo.x,hi.x);
    let b=clamp(sqrt(max(0.,(r-lo.y)*(r+lo.y))),a,hi.x);
    let ya=sqrt(max(0.,(r-a)*(r+a)));
    let yb=sqrt(max(0.,(r-b)*(r+b)));
    let angle=atan2(max(0.,b*ya-a*yb),a*b+ya*yb);
    let t=angle*angle;
    let arc=select(angle-sin(angle),angle*t*(1./6.-t*(1./120.-t/5040.)),angle<0.25);
    return clamp((hi.x-b)*(hi.y-lo.y)+(b-a)*(hi.y-0.5*(ya+yb))-0.5*r*r*arc,0.,total);
}
fn box_area(r:vec4f,radius:f32,lo:vec2f,hi:vec2f)->f32 {
    let a=max(lo,r.xy); let b=min(hi,r.xy+r.zw);
    if(any(b<=a)){return 0.;}
    let rad=clamp(radius,0.,min(r.z,r.w)*0.5);
    let area=(b.x-a.x)*(b.y-a.y);
    if(rad==0.){return area;}
    let l=r.xy+rad; let h=r.xy+r.zw-rad;
    return area-corner_loss(l-b,l-a,rad)-corner_loss(a-h,b-h,rad)
        -corner_loss(vec2f(l.x-b.x,a.y-h.y),vec2f(l.x-a.x,b.y-h.y),rad)
        -corner_loss(vec2f(a.x-h.x,l.y-b.y),vec2f(b.x-h.x,l.y-a.y),rad);
}
fn read4(i:u32)->vec4f {
    return bitcast<vec4f>(vec4u(words[i],words[i+1],words[i+2],words[i+3]));
}
fn arc_area(i:u32,p:vec2f)->f32 {
    let ab=read4(i);
    let cd=read4(i+4u);
    let lo=max(0.,cd.x-p.y);
    let hi=min(1.,cd.y-p.y);
    if(lo>=hi){return 0.;}
    let a=ab.xy-p;
    let right=ab.z>0.;
    let x=select(a.x-1.,-a.x,right);
    let y=select(a.y-hi,lo-a.y,ab.w>0.);
    let loss=corner_loss(vec2f(x,y),vec2f(x+1.,y+hi-lo),abs(ab.z));
    return select(loss,hi-lo-loss,right);
}
// jump_bins::pack 使用块内物理坐标。背景可能随行变化，颜色差可为负。
fn jump_pixel(s:Shape,origin:vec2f)->vec4f {
    let p=origin-s.rect.xy;
    let row=u32(p.y);
    let table=bitcast<u32>(s.params.y);
    let tag=words[table];
    let indexed=(tag&0x80000000u)!=0u;
    let lines=(tag&0x40000000u)!=0u;
    let payload=tag&0x3fffffffu;
    let bg=words[table+1u];
    var color=s.color;
    if(bg!=0xffffffffu){color=read4(bg+row*4u);}
    var first=0u;
    var end=payload;
    if(indexed){
        first=words[payload+row];
        end=words[payload+row+1u];
    }
    var correction=vec4f(0);
    for(var j=first;j<end;j++){
        var base=table+2u+j*select(13u,8u,lines);
        if(indexed){base=words[j];}
        var degree=1u;
        if(!lines){degree=words[base]; base++;}
        var area=0.;
        if(degree==0u){
            area=arc_area(base,p);
        }else{
            area=curve_area(base,degree,vec4f(0.,0.,1.,1.),p,p+1.);
        }
        let delta=read4(base+select(8u,4u,lines))*area-correction;
        let sum=color+delta;
        correction=(sum-color)-delta;
        color=sum;
    }
    return vec4f(color.rgb,saturate(color.a));
}
@fragment fn fs(tile:Tile)->@location(0) vec4f {
    let p=floor(tile.p.xy);
    var out=vec4f(0);
    for(var i=tile.span.x;i<tile.span.y;i+=info.stride){
        let refid=tiles[i];
        let short=info.stride==1u;
        let id=select(refid,refid&0xfffffu,short);
        let s=shapes[id];
        if(s.params.x==4.){return jump_pixel(s,p);}
        var k=info.clips+4u*(refid>>20u);
        if(!short){k=tiles[i+1];}
        let lo=max(p,bitcast<vec2f>(vec2u(tiles[k],tiles[k+1])));
        let hi=min(p+1.,bitcast<vec2f>(vec2u(tiles[k+2],tiles[k+3])));
        // 直接积分仅在单位缩放下成立。扫描表使用物理坐标，不再缩放。
        let r=s.rect;
        if(any(hi<=lo)||any(hi<=r.xy)||any(lo>=r.xy+r.zw)){continue;}
        var area=0.;
        if(s.params.x==0.){
            let rad=s.params.y; let w=s.params.z;
            area=box_area(r,rad,lo,hi);
            if(w>0.){area-=box_area(r+vec4f(w,w,-2.*w,-2.*w),rad-w,lo,hi);}
        }else if(s.params.x==1.){area=glyph(r,s.params,lo,hi);}
        // 直接积分的包含链已经编码为相对父层的颜色差。
        out+=s.color*clamp(area,0.,(hi.x-lo.x)*(hi.y-lo.y));
    }
    return vec4f(out.rgb,saturate(out.a));
}
